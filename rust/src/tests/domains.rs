use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::db;
use laravel::event;
use laravel::foundation::ApplicationBuilder;
use laravel::http::Method;
use laravel::http::client;
use laravel::model::{create, update};
use laravel::routing::Params;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde::Deserialize;

use super::{
    Account, PLAIN, SECRET, Site, Team, WILDCARD, WITH_WWW, ZERO_DOWNTIME, add, at, cloud_answer, configure, fixture,
    new_team, resolved_owner, test_app, wakes, work,
};
use crate::events::{DomainActivated, DomainDeactivated, DomainNeedsOperator, DomainPreVerified, DomainRemoved};
use crate::lifecycle::{CloudDomains, wake_for, wake_time};
use crate::testing::FakeCloud;
use crate::{
    AddDomainError, CloudDomainsConfig, Cloudflare, CustomDomain, Domain, DomainOptions, HasCustomDomains,
    HostnameError, NotConfigured, OperatorError, Reason, ResolveCustomDomain, State, WwwRedirect, resolve,
};

/// Converts the error first, as `?` does in a handler.
fn hostname_error<E: Into<laravel::Error>>(result: Result<Domain, E>) -> Option<HostnameError> {
    let error: laravel::Error = result.err()?.into();

    error.downcast_ref().copied()
}

/// Counts the queries that follow.
fn count_queries() -> Arc<AtomicUsize> {
    let count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&count);
    db::listen(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    });

    count
}

#[laravel::test(app = test_app)]
async fn a_domain_goes_from_added_to_removed(app: Application) -> laravel::Result<()> {
    let cloud = FakeCloud::new(&app);
    let events = event::fake();
    let team = new_team().await?;

    let mut domain = team.add_custom_domain("Portal.Example.com").await?;
    assert_eq!(domain.hostname, "portal.example.com");
    assert_eq!(domain.state, State::Provisioning);
    assert!(domain.dns_records().is_empty());

    cloud.provision(&mut domain).await;
    assert_eq!(domain.state, State::PendingDns);
    assert_eq!(domain.dns_records()[0].kind, "A");
    assert_eq!(resolved_owner("portal.example.com").await?, None);

    cloud.activate(&mut domain).await;
    assert!(domain.is_active());
    let (mut resolved, owner) = resolve::<Team>("PORTAL.example.com.").await?.expect("an active domain");
    assert_eq!(owner.id, team.id);
    events.assert_dispatched_where::<DomainActivated>(|event| event.domain.is_active());

    resolved.remove().await?;
    assert_eq!(resolved.state, State::Removing);
    assert_eq!(resolved_owner("portal.example.com").await?, None);
    events.assert_dispatched::<DomainDeactivated>();

    cloud.finish_removal(&domain).await;
    app.assert_model_missing(&domain).await;
    events.assert_dispatched_where::<DomainRemoved>(|event| {
        event.id == domain.id && event.owner_type == "team" && event.owner_id == team.id.to_string()
    });

    // Removing twice is harmless.
    domain.remove().await
}

#[laravel::test(app = test_app)]
async fn every_kind_of_owner_has_its_own_domains(app: Application) -> laravel::Result<()> {
    let cloud = FakeCloud::new(&app);
    let team = new_team().await?;
    let site = create!(Site {}).await?;

    let first = add(&team).await?;
    new_team().await?.add_custom_domain("other.example.com").await?;
    let mut second = site.add_custom_domain("site.example.com").await?;

    let domains = team.custom_domains().get().await?;
    assert_eq!(domains.iter().map(|domain| domain.id).collect::<Vec<_>>(), [first.id]);

    let found = site.custom_domains().sole().await?;
    assert_eq!((found.id, found.owner_type.as_str()), (second.id, "website"));
    assert_eq!(found.owner::<Site>().await?.map(|owner| owner.uuid), Some(site.uuid));
    assert!(found.owner::<Team>().await?.is_none());

    cloud.activate(&mut second).await;
    assert!(resolve::<Team>("site.example.com").await?.is_none());
    let (_, owner) = resolve::<Site>("site.example.com").await?.expect("an active domain");
    assert_eq!(owner.uuid, site.uuid);

    Ok(())
}

#[laravel::test(app = test_app)]
async fn owners_of_another_kind_with_the_same_key_stay_apart(app: Application) -> laravel::Result<()> {
    let team = new_team().await?;
    let account = Account::find_or_fail(team.id).await?;
    let mut domain = add(&team).await?;
    FakeCloud::new(&app).activate(&mut domain).await;

    assert!(resolve::<Account>("portal.example.com").await?.is_none());
    assert!(domain.owner::<Account>().await?.is_none());
    assert_eq!(account.custom_domains().count().await?, 0);
    assert_eq!(
        hostname_error(account.add_custom_domain("portal.example.com").await),
        Some(HostnameError::Unavailable)
    );

    team.add_custom_domain_with("example.org", WILDCARD).await?;
    assert_eq!(
        hostname_error(account.add_custom_domain("shop.example.org").await),
        Some(HostnameError::Unavailable)
    );

    Ok(())
}

#[laravel::test(app = test_app)]
async fn a_failed_setup_starts_again_when_asked(app: Application) -> laravel::Result<()> {
    let cloud = FakeCloud::new(&app);
    let mut domain = add(&new_team().await?).await?;

    cloud.fail(&mut domain).await;
    assert_eq!(
        (domain.state, domain.reason),
        (State::NeedsAttention, Some(Reason::SetupFailed))
    );

    domain.verify().await?;
    work(&app).await;

    domain.refresh().await?;
    assert_eq!((domain.state, domain.reason), (State::PendingDns, None));
    assert_eq!(domain.attempt, 2);

    cloud.activate(&mut domain).await;
    assert!(domain.is_active());

    Ok(())
}

fn create_with_reserved_hostnames() -> Application {
    configure()
        .refresh_database()
        .with_config(|config, _| {
            config.section_mut::<CloudDomainsConfig>().reserved = vec!["*.saas.example".to_owned()];
        })
        .create()
}

#[laravel::test(app = create_with_reserved_hostnames)]
async fn reserved_and_invalid_hostnames_are_refused(app: Application) -> laravel::Result<()> {
    let team = new_team().await?;

    for (hostname, error) in [
        ("app.example.net", HostnameError::Reserved),
        ("x.saas.example", HostnameError::Reserved),
        ("x.laravel.cloud", HostnameError::Reserved),
        ("localhost", HostnameError::Invalid),
    ] {
        assert_eq!(
            hostname_error(team.add_custom_domain(hostname).await),
            Some(error),
            "{hostname}"
        );
    }
    for (hostname, options, error) in [
        // The host of `APP_URL` is app.example.net.
        ("example.net", WILDCARD, HostnameError::Reserved),
        ("saas.example", WILDCARD, HostnameError::Reserved),
        ("saas.example", WITH_WWW, HostnameError::Reserved),
        ("www.example.com", WITH_WWW, HostnameError::Invalid),
    ] {
        assert_eq!(
            hostname_error(team.add_custom_domain_with(hostname, options).await),
            Some(error),
            "{hostname}, {options:?}"
        );
    }
    app.assert_database_empty("cloud_domains").await;

    Ok(())
}

#[laravel::test(app = create_with_reserved_hostnames)]
async fn only_cloud_hosts_resolve_to_nothing_without_a_query(app: Application) -> laravel::Result<()> {
    let mut domain = add(&new_team().await?).await?;
    FakeCloud::new(&app).activate(&mut domain).await;
    // The customer connected this one before the application reserved it.
    update!(domain {
        hostname: "x.saas.example".to_owned()
    })
    .await?;
    let queries = count_queries();

    for hostname in ["x.laravel.cloud", "X.laravel.cloud.", "localhost"] {
        assert_eq!(resolved_owner(hostname).await?, None, "{hostname}");
    }
    assert_eq!(queries.load(Ordering::SeqCst), 0);

    assert!(resolved_owner("x.saas.example").await?.is_some());
    assert!(queries.load(Ordering::SeqCst) > 0);

    // This one connected before it became the host of `APP_URL`.
    update!(domain {
        hostname: "app.example.net".to_owned()
    })
    .await?;
    assert!(resolved_owner("app.example.net").await?.is_some());

    Ok(())
}

#[laravel::test(app = test_app)]
async fn the_first_owner_to_add_a_hostname_holds_it_until_removal(app: Application) -> laravel::Result<()> {
    let cloud = FakeCloud::new(&app);
    let (first, second) = (new_team().await?, new_team().await?);
    let mut domain = add(&first).await?;
    let unavailable = Some(HostnameError::Unavailable);

    assert_eq!(first.add_custom_domain("PORTAL.example.com").await?.id, domain.id);
    assert_eq!(hostname_error(add(&second).await), unavailable);

    cloud.provision(&mut domain).await;
    domain.remove().await?;
    assert_eq!(hostname_error(add(&first).await), unavailable);
    assert_eq!(hostname_error(add(&second).await), unavailable);

    cloud.finish_removal(&domain).await;
    assert_eq!(add(&second).await?.owner_id, second.id.to_string());

    Ok(())
}

#[derive(Debug, Deserialize)]
struct Claim {
    hostname: String,
    options: DomainOptions,
}

#[laravel::test(app = test_app)]
async fn overlapping_domains_are_refused(_app: Application) -> laravel::Result<()> {
    #[derive(Deserialize)]
    struct File {
        overlaps: Vec<Case>,
    }
    #[derive(Debug, Deserialize)]
    struct Case {
        existing: Claim,
        added: Claim,
        same_owner: Option<String>,
        other_owner: Option<String>,
    }
    let Some(file) = fixture::<File>("options.json") else {
        return Ok(());
    };
    let (first, second) = (new_team().await?, new_team().await?);

    assert!(!file.overlaps.is_empty());
    for case in file.overlaps {
        for (team, expected) in [(&first, &case.same_owner), (&second, &case.other_owner)] {
            let existing = &case.existing;
            first
                .add_custom_domain_with(&existing.hostname, existing.options)
                .await?;

            let added = team
                .add_custom_domain_with(&case.added.hostname, case.added.options)
                .await;

            let expected = expected.as_deref().map(|code| {
                assert_eq!(code, "hostname_unavailable");

                HostnameError::Unavailable
            });
            assert_eq!(hostname_error(added), expected, "team {} in {case:?}", team.id);
            db::table("cloud_domains").delete().await?;
        }
    }

    Ok(())
}

#[laravel::test(app = test_app)]
async fn a_host_resolves_to_the_domain_that_covers_it(app: Application) -> laravel::Result<()> {
    #[derive(Deserialize)]
    struct File {
        resolving: Vec<Case>,
    }
    #[derive(Deserialize)]
    struct Case {
        claims: Vec<Claim>,
        matches: BTreeMap<String, Option<String>>,
    }
    let Some(file) = fixture::<File>("options.json") else {
        return Ok(());
    };
    let cloud = FakeCloud::new(&app);
    // Every claim in the file has the same owner.
    let team = new_team().await?;

    assert!(!file.resolving.is_empty());
    for case in file.resolving {
        for claim in &case.claims {
            let mut domain = team.add_custom_domain_with(&claim.hostname, claim.options).await?;
            cloud.activate(&mut domain).await;
        }

        for (host, expected) in case.matches {
            let found = resolve::<Team>(&host).await?.map(|(domain, _)| domain.hostname);
            assert_eq!(found, expected, "{host} with {:?}", case.claims);
        }
        db::table("cloud_domains").delete().await?;
    }

    Ok(())
}

#[laravel::test(app = test_app)]
async fn a_host_never_falls_back_to_a_wildcard_when_its_own_domain_has_no_owner(
    app: Application,
) -> laravel::Result<()> {
    let cloud = FakeCloud::new(&app);
    let (team, gone) = (new_team().await?, new_team().await?);
    let mut wildcard = team.add_custom_domain_with("example.com", WILDCARD).await?;
    let mut exact = team.add_custom_domain("shop.example.com").await?;
    cloud.activate(&mut wildcard).await;
    cloud.activate(&mut exact).await;

    let queries = count_queries();
    assert_eq!(resolved_owner("other.example.com").await?, Some(team.id));
    // One for the domain, and one for its owner.
    assert_eq!(queries.load(Ordering::SeqCst), 2);

    update!(exact { owner_type: "website" }).await?;
    assert_eq!(resolved_owner("shop.example.com").await?, None);

    update!(exact {
        owner_type: "team",
        owner_id: gone.id.to_string()
    })
    .await?;
    assert_eq!(resolved_owner("shop.example.com").await?, Some(gone.id));
    gone.delete().await?;
    assert_eq!(resolved_owner("shop.example.com").await?, None);

    Ok(())
}

#[laravel::test(app = test_app)]
async fn a_zero_downtime_domain_resolves_before_the_switch(app: Application) -> laravel::Result<()> {
    let cloud = FakeCloud::new(&app);
    let events = event::fake();
    let team = new_team().await?;
    let mut domain = team.add_custom_domain_with("portal.example.com", ZERO_DOWNTIME).await?;
    let purposes = |domain: &Domain| -> Vec<String> {
        domain
            .dns_records()
            .iter()
            .map(|record| record.purpose.clone())
            .collect()
    };

    cloud.provision(&mut domain).await;
    assert_eq!(domain.state, State::PreVerifying);
    assert_eq!(purposes(&domain), ["ownership", "certificate"]);
    assert_eq!(resolved_owner("portal.example.com").await?, None);

    // Asking for a check changes nothing until Laravel Cloud says so.
    domain.verify().await?;
    work(&app).await;
    domain.refresh().await?;
    assert_eq!(domain.state, State::PreVerifying);
    assert_eq!(purposes(&domain), ["ownership", "certificate"]);

    cloud.pre_verify(&mut domain).await;
    assert_eq!(domain.state, State::PreVerified);
    assert!(!domain.is_active());
    assert_eq!(purposes(&domain), ["ownership", "certificate", "origin"]);
    assert_eq!(resolved_owner("portal.example.com").await?, Some(team.id));

    domain.verify().await?;
    work(&app).await;
    cloud.pre_verify(&mut domain).await;
    assert_eq!(domain.state, State::PreVerified);
    events.assert_dispatched_times::<DomainPreVerified>(1);
    events.assert_not_dispatched::<DomainActivated>();

    cloud.activate(&mut domain).await;
    assert!(domain.is_active());
    events.assert_dispatched_times::<DomainActivated>(1);

    Ok(())
}

#[laravel::test(app = test_app)]
async fn a_pre_verified_domain_that_ends_was_never_active(app: Application) -> laravel::Result<()> {
    let cloud = FakeCloud::new(&app);
    let events = event::fake();
    let team = new_team().await?;
    let mut failed = team.add_custom_domain_with("a.example.com", ZERO_DOWNTIME).await?;
    let mut removed = team.add_custom_domain_with("b.example.com", ZERO_DOWNTIME).await?;
    let mut early = team.add_custom_domain_with("c.example.com", ZERO_DOWNTIME).await?;
    cloud.pre_verify(&mut failed).await;
    cloud.pre_verify(&mut removed).await;

    cloud.fail(&mut failed).await;
    assert_eq!(failed.reason, Some(Reason::SetupFailed));
    assert!(failed.dns_records().iter().any(|record| record.purpose == "origin"));
    removed.remove().await?;
    cloud.finish_removal(&removed).await;
    // This one isn't ready for the switch, so it still leaves out the origin records.
    cloud.fail(&mut early).await;
    assert_eq!(early.state, State::NeedsAttention);
    assert!(early.dns_records().iter().all(|record| record.purpose != "origin"));

    events.assert_dispatched_times::<DomainRemoved>(1);
    events.assert_not_dispatched::<DomainDeactivated>();

    Ok(())
}

#[laravel::test(app = test_app)]
async fn the_fake_supports_every_option(app: Application) -> laravel::Result<()> {
    let cloud = FakeCloud::new(&app);
    let team = new_team().await?;

    for (index, options) in [
        PLAIN,
        WILDCARD,
        WITH_WWW,
        ZERO_DOWNTIME,
        DomainOptions {
            zero_downtime: true,
            cloudflare: Cloudflare::Proxy,
            www_redirect: Some(WwwRedirect::RootToWww),
            wildcard: true,
        },
    ]
    .into_iter()
    .enumerate()
    {
        let hostname = format!("site-{index}.example.com");
        let mut domain = team.add_custom_domain_with(&hostname, options).await?;
        if options.zero_downtime {
            cloud.pre_verify(&mut domain).await;
            assert_eq!(domain.state, State::PreVerified, "{options:?}");
        }

        cloud.activate(&mut domain).await;
        assert!(domain.is_active(), "{options:?}");
        assert_eq!(domain.options(), options);
        for (label, covered) in [
            ("www", options.www_redirect.is_some() || options.wildcard),
            ("shop", options.wildcard),
        ] {
            let found = resolved_owner(&format!("{label}.{hostname}")).await?;
            assert_eq!(found.is_some(), covered, "{label} with {options:?}");
        }
        let origins = domain
            .dns_records()
            .iter()
            .filter(|record| record.purpose == "origin")
            .count();
        let names = 1 + usize::from(options.www_redirect.is_some()) + usize::from(options.wildcard);
        assert_eq!(origins, names, "{options:?}");

        cloud.fail(&mut domain).await;
        assert_eq!(domain.reason, Some(Reason::NotReady), "{options:?}");
    }

    Ok(())
}

#[laravel::test(app = test_app)]
async fn a_repeated_create_sends_the_same_options(app: Application) -> laravel::Result<()> {
    let options = DomainOptions {
        zero_downtime: true,
        cloudflare: Cloudflare::Proxy,
        ..WILDCARD
    };
    let http = client::fake().with("*", 500);
    let team = new_team().await?;
    let mut domain = team.add_custom_domain_with("portal.example.com", options).await?;

    // Adding it again doesn't change the options.
    let same = team.add_custom_domain_with("portal.example.com", WITH_WWW).await?;
    assert_eq!((same.id, same.options()), (domain.id, options));

    work(&app).await;
    domain.refresh().await?;
    CloudDomains::resolve().await?.process(&mut domain).await?;

    let sent = http.sent();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].data(), sent[1].data());
    assert_eq!(sent[0].header("idempotency-key"), sent[1].header("idempotency-key"));
    assert_eq!(sent[0].data()["cloudflare_strategy"], "dns_proxy");
    assert_eq!(sent[0].data()["www_redirect"], serde_json::Value::Null);

    Ok(())
}

#[laravel::test(app = test_app)]
async fn a_domain_that_the_list_misses_still_needs_every_name(_app: Application) -> laravel::Result<()> {
    if fixture::<serde_json::Value>("options.json").is_none() {
        return Ok(());
    }
    let team = new_team().await?;
    let mut domain = team.add_custom_domain_with("portal.example.com", WITH_WWW).await?;
    update!(domain {
        state: State::PendingDns,
        cloud_id: "domain-1".to_owned()
    })
    .await?;
    let _http = client::fake()
        .with("*/domains/domain-1", cloud_answer("domain-www-pending"))
        .with("*", json!({ "data": [] }));

    CloudDomains::resolve().await?.poll().await?;

    domain.refresh().await?;
    assert_eq!(domain.state, State::PendingDns);
    assert_eq!(domain.hostname_status.as_deref(), Some("pending"));
    assert_eq!(domain.dns_records().len(), 2);

    Ok(())
}

#[laravel::test(app = test_app)]
async fn a_row_from_the_previous_version_has_no_options(_app: Application) -> laravel::Result<()> {
    let id = laravel::str::Uuid::max();
    db::table("cloud_domains")
        .insert(db::values! {
            id: id,
            owner_type: "team",
            owner_id: "1",
            hostname: "portal.example.com",
            state: State::Provisioning,
            environment_id: "env-1",
            created_at: laravel::now(),
            updated_at: laravel::now(),
        })
        .await?;

    assert_eq!(Domain::find_or_fail(id).await?.options(), DomainOptions::default());

    Ok(())
}

#[laravel::test(app = test_app)]
async fn a_refused_overlap_does_not_break_the_callers_transaction(app: Application) -> laravel::Result<()> {
    let (first, second) = (new_team().await?, new_team().await?);
    first.add_custom_domain_with("example.com", WILDCARD).await?;

    db::transaction(async |_| {
        let refused = second.add_custom_domain("shop.example.com").await;
        assert_eq!(hostname_error(refused), Some(HostnameError::Unavailable));
        second.add_custom_domain("shop.example.org").await?;

        Ok(())
    })
    .await?;

    app.assert_database_count("cloud_domains", 2).await;

    Ok(())
}

#[laravel::test(app = test_app)]
async fn adding_a_domain_creates_it_without_waiting_for_the_sync(app: Application) -> laravel::Result<()> {
    let _cloud = FakeCloud::new(&app);
    let mut domain = add(&new_team().await?).await?;

    work(&app).await;

    domain.refresh().await?;
    assert_eq!(domain.dns_records().len(), 1);

    Ok(())
}

#[laravel::test(app = test_app)]
async fn a_rolled_back_add_leaves_nothing_behind(app: Application) -> laravel::Result<()> {
    let team = new_team().await?;

    let result: laravel::Result<()> = db::transaction(async |_| {
        add(&team).await?;

        Err(HostnameError::Invalid.into())
    })
    .await;

    assert!(result.is_err());
    app.assert_database_empty("cloud_domains").await;
    app.assert_database_empty("jobs").await;

    Ok(())
}

#[laravel::test(app = test_app)]
async fn a_new_domain_is_due_again_at_the_next_sync(app: Application) -> laravel::Result<()> {
    let cloud = FakeCloud::new(&app);
    app.travel_to("2026-01-01T00:00:20Z".parse::<Timestamp>()?);
    let mut domain = add(&new_team().await?).await?;

    cloud.provision(&mut domain).await;
    CloudDomains::resolve().await?.poll().await?;

    domain.refresh().await?;
    assert_eq!(domain.next_check_at, Some("2026-01-01T00:01:00Z".parse()?));

    Ok(())
}

#[laravel::test(app = test_app)]
async fn retry_after_is_respected(app: Application) -> laravel::Result<()> {
    app.freeze_second();
    let _http = client::fake().with("*", client::response().status(429).header("retry-after", "900"));
    let mut domain = add(&new_team().await?).await?;

    work(&app).await;

    domain.refresh().await?;
    assert_eq!(domain.next_check_at, Some(laravel::now().timestamp() + 15.minutes()));

    Ok(())
}

#[laravel::test(app = test_app)]
async fn secrets_stay_out_of_jobs_and_json(_app: Application) -> laravel::Result<()> {
    let mut domain = add(&new_team().await?).await?;

    let payload: String = db::table("jobs").value("payload").await?.expect("a job");
    assert!(payload.contains(&domain.id.to_string()), "{payload}");
    assert!(!payload.contains(SECRET), "{payload}");

    update!(domain {
        operator_error: OperatorError::Unauthorized
    })
    .await?;
    let json = serde_json::to_string(&domain)?;
    for hidden in [
        "operator_error",
        "unauthorized",
        "environment",
        "env-1",
        "cloud_id",
        "attempt",
        "create_",
    ] {
        assert!(!json.contains(hidden), "the JSON shows {hidden}: {json}");
    }
    assert!(json.contains(r#""dns_records":null"#), "{json}");
    assert!(
        json.contains(r#""zero_downtime":false,"cloudflare":"none","www_redirect":null,"wildcard":false"#),
        "{json}"
    );

    Ok(())
}

fn configure_with_a_route() -> ApplicationBuilder {
    configure().with_routing(|routing, _| {
        routing.web(|route| {
            route.get("/", async |request: laravel::http::Request| {
                let found = resolve::<Team>(&request.host()).await?;

                Ok::<_, laravel::Error>(found.map_or("unknown".to_owned(), |(domain, _)| domain.hostname))
            });
            route
                .get("/tenant", async |CustomDomain(found): CustomDomain<Team>| {
                    found.map_or("nobody".to_owned(), |(domain, team)| {
                        format!("team {} on {}", team.id, domain.hostname)
                    })
                })
                .middleware(ResolveCustomDomain::<Team>::new());
            route.get("/forgotten", async |CustomDomain(found): CustomDomain<Team>| {
                found.map_or("nobody".to_owned(), |(domain, _)| domain.hostname)
            });
            route.get("/add/{hostname}", async |Params(hostname): Params<String>| {
                let domain = new_team().await?.add_custom_domain(&hostname).await?;

                Ok::<_, laravel::Error>(domain.hostname)
            });
        });
    })
}

fn create_with_a_route() -> Application {
    configure_with_a_route().refresh_database().create()
}

/// Its database has no tables, so every query fails.
fn create_without_tables() -> Application {
    configure_with_a_route()
        .with_envs([("DATABASE_URL", "sqlite::memory:")])
        .create()
}

#[laravel::test(app = create_with_a_route)]
async fn a_handler_resolves_the_request_host(app: Application) -> laravel::Result<()> {
    let mut domain = add(&new_team().await?).await?;
    FakeCloud::new(&app).activate(&mut domain).await;

    app.get("https://portal.example.com/")
        .await
        .assert_ok()
        .assert_see("portal.example.com");
    app.get("https://other.example.com/")
        .await
        .assert_ok()
        .assert_see("unknown");

    Ok(())
}

#[laravel::test(app = create_with_a_route)]
async fn the_middleware_shares_the_domain_and_its_owner(app: Application) -> laravel::Result<()> {
    let team = new_team().await?;
    let mut domain = add(&team).await?;
    FakeCloud::new(&app).activate(&mut domain).await;

    app.get("https://portal.example.com/tenant")
        .await
        .assert_ok()
        .assert_see(&format!("team {} on portal.example.com", team.id));
    for host in ["other.example.com", "app.example.net"] {
        app.get(format!("https://{host}/tenant"))
            .await
            .assert_ok()
            .assert_see("nobody");
    }
    app.get("https://portal.example.com/forgotten").await.assert_status(500);

    Ok(())
}

#[laravel::test(app = create_without_tables)]
async fn the_middleware_reports_a_database_error(app: Application) {
    app.get("https://portal.example.com/tenant").await.assert_status(500);
    app.get("https://my-app.laravel.cloud/tenant")
        .await
        .assert_ok()
        .assert_see("nobody");
}

#[laravel::test(app = create_with_a_route)]
async fn a_handler_that_returns_a_hostname_error_responds_with_422(app: Application) {
    for (hostname, error) in [
        ("localhost", HostnameError::Invalid),
        ("x.laravel.cloud", HostnameError::Reserved),
    ] {
        app.get(format!("/add/{hostname}"))
            .header("accept", "application/json")
            .await
            .assert_status(422)
            .assert_error::<HostnameError>()
            .assert_json(json!({ "message": error.to_string() }));
    }
}

#[test]
fn other_errors_keep_their_status() {
    let error = AddDomainError::from(laravel::abort_with(503, "Back soon."));
    assert_eq!(error.to_string(), "Back soon.");

    assert_eq!(laravel::Error::from(error).status(), 503);
}

#[laravel::test(app = test_app)]
async fn the_sync_runs_hourly(app: Application) {
    app.command("schedule:list")
        .await
        .assert_successful()
        .assert_output_contains("cloud-domains:sync")
        .assert_output_contains("0 * * * *");
}

const TOKEN: &str = "LARAVEL_CLOUD_API_TOKEN";
const ENVIRONMENT: &str = "LARAVEL_CLOUD_ENVIRONMENT_ID";
const FALLBACK: &str = "LARAVEL_CLOUD_ENV_UUID";

#[laravel::test]
async fn missing_settings_are_reported() -> laravel::Result<()> {
    for blank in ["", " \t "] {
        for (missing, expected, message) in [
            (&[TOKEN][..], NotConfigured::Token, "set LARAVEL_CLOUD_API_TOKEN"),
            (
                &[ENVIRONMENT],
                NotConfigured::Environment,
                "set LARAVEL_CLOUD_ENVIRONMENT_ID",
            ),
            (
                &[TOKEN, ENVIRONMENT],
                NotConfigured::Both,
                "set LARAVEL_CLOUD_API_TOKEN and LARAVEL_CLOUD_ENVIRONMENT_ID",
            ),
        ] {
            let app = configure()
                .refresh_database()
                .with_envs(missing.iter().map(|setting| (*setting, blank)))
                .with_env(FALLBACK, blank)
                .create();

            app.scope(async || {
                let http = client::fake();
                let sync = app.command("cloud-domains:sync").await;
                sync.assert_failed().assert_error_output_contains(message);
                for setting in [TOKEN, ENVIRONMENT] {
                    if !missing.contains(&setting) {
                        sync.assert_error_output_missing(setting);
                    }
                }
                app.command("cloud-domains:status")
                    .await
                    .assert_failed()
                    .assert_output_contains("Missing")
                    .assert_output_contains("Not checked");
                http.assert_nothing_sent();

                let error = new_team()
                    .await?
                    .add_custom_domain("portal.example.com")
                    .await
                    .expect_err("a missing setting");
                assert!(
                    matches!(error, AddDomainError::NotConfigured(error) if error == expected),
                    "{error:?}"
                );
                assert_eq!(error.to_string(), message);
                let error = laravel::Error::from(error);
                assert_eq!(error.downcast_ref(), Some(&expected));
                assert_eq!(error.status(), 500);
                app.assert_database_empty("cloud_domains").await;
                app.assert_database_empty("jobs").await;

                Ok::<_, laravel::Error>(())
            })
            .await?;
        }
    }

    Ok(())
}

#[laravel::test]
async fn the_environment_id_has_a_fallback() {
    let environment = |app: &Application| app.config().section::<CloudDomainsConfig>().environment.clone();

    for (id, fallback, expected) in [
        ("env-1", "env-2", "env-1"),
        ("env-1", "", "env-1"),
        ("", "env-2", "env-2"),
        (" \t ", "env-2", "env-2"),
        ("", "", ""),
        (" ", " ", ""),
    ] {
        let app = configure()
            .with_envs([(ENVIRONMENT, id), (FALLBACK, fallback)])
            .create();

        assert_eq!(environment(&app), expected, "{id:?}, {fallback:?}");
    }

    let app = configure()
        .with_envs([(ENVIRONMENT, "env-1"), (FALLBACK, "env-2")])
        .with_config(|config, _| {
            "env-3".clone_into(&mut config.section_mut::<CloudDomainsConfig>().environment);
        })
        .create();
    assert_eq!(environment(&app), "env-3");
}

#[laravel::test(app = test_app)]
async fn a_list_that_exceeds_the_page_limit_needs_operator_attention(app: Application) -> laravel::Result<()> {
    let mut domain = add(&new_team().await?).await?;
    update!(domain {
        state: State::Active,
        cloud_id: "domain-1".to_owned()
    })
    .await?;
    let http = client::fake().with("*", json!({ "data": [], "links": { "next": "more" } }));

    CloudDomains::resolve().await?.poll().await?;

    http.assert_sent_count(100);
    domain.refresh().await?;
    assert!(domain.is_active());
    assert_eq!(domain.operator_error, Some(OperatorError::PaginationLimitExceeded));
    app.command("cloud-domains:status")
        .await
        .assert_failed()
        .assert_output_contains("100 pages");

    Ok(())
}

#[laravel::test(app = test_app)]
async fn a_partial_list_cannot_confirm_removal(_app: Application) -> laravel::Result<()> {
    let mut domain = add(&new_team().await?).await?;
    update!(domain {
        state: State::Removing,
        cloud_id: "domain-1".to_owned()
    })
    .await?;
    let http = client::fake()
        .with("*/domains/domain-1", 404)
        .with("*", json!({ "data": [], "links": { "next": "more" } }));

    CloudDomains::resolve().await?.process(&mut domain).await?;

    http.assert_sent(|request| request.method() == laravel::http::Method::DELETE);
    http.assert_sent_count(101);
    domain.refresh().await?;
    assert_eq!(domain.state, State::Removing);
    assert_eq!(domain.operator_error, Some(OperatorError::PaginationLimitExceeded));
    assert_eq!(
        hostname_error(add(&new_team().await?).await),
        Some(HostnameError::Unavailable)
    );

    Ok(())
}

#[laravel::test(app = test_app)]
async fn the_status_command_shows_problems_to_the_operator(app: Application) -> laravel::Result<()> {
    let _http = client::fake().with("*", json!({ "data": [] }));
    let mut domain = add(&new_team().await?).await?;

    app.command("cloud-domains:status")
        .await
        .assert_successful()
        .assert_output_contains("env-1");

    update!(domain {
        operator_error: OperatorError::Unauthorized
    })
    .await?;

    app.command("cloud-domains:status")
        .await
        .assert_failed()
        .assert_output_contains("portal.example.com")
        .assert_output_contains("Laravel Cloud refused the request")
        .assert_output_missing(SECRET)
        .assert_error_output_contains("1 domain can't continue");

    update!(domain {
        operator_error: OperatorError::EnvironmentMismatch
    })
    .await?;

    app.command("cloud-domains:status")
        .await
        .assert_failed()
        .assert_output_contains("This domain belongs to another environment than the one your application uses.");

    Ok(())
}

#[laravel::test(app = test_app)]
async fn the_status_command_tests_the_connection(app: Application) -> laravel::Result<()> {
    let refused =
        "Laravel Cloud refused the request. Check the token's expiry and permissions, and your organization's billing.";
    let no_answer = "No answer. Try again later.";
    let mut domain = add(&new_team().await?).await?;
    domain.refresh().await?;

    for (status, text, code) in [
        (Some(200), "Connected", 0),
        (Some(401), refused, 1),
        (Some(403), refused, 1),
        (Some(404), "The token can't reach the environment.", 1),
        (
            Some(422),
            "Laravel Cloud rejected the request. Update this package, or report the problem.",
            1,
        ),
        (Some(429), no_answer, 0),
        (Some(500), no_answer, 0),
        (None, no_answer, 0),
    ] {
        let events = event::fake();
        let http = client::fake().with(
            "*",
            match status {
                Some(status) => client::response().status(status).json(json!({ "data": [] })).into(),
                None => client::failed_connection(),
            },
        );

        let result = app.command("cloud-domains:status").await;

        result.assert_exit_code(code);
        let row = format!("Laravel Cloud {text}");
        let output = result
            .output()
            .split(|letter: char| letter.is_whitespace() || "│┆|".contains(letter))
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(output.contains(&row), "{row:?} for {status:?} in {output}");
        http.assert_sent_count(1);
        http.assert_sent(|request| {
            request.method() == Method::GET
                && request
                    .url()
                    .starts_with("https://cloud.laravel.com/api/environments/env-1/domains")
        });
        events.assert_not_dispatched::<DomainNeedsOperator>();
        let before = format!("{domain:?}");
        domain.refresh().await?;
        assert_eq!(format!("{domain:?}"), before);
        app.assert_database_count("jobs", 2).await;
    }

    Ok(())
}

#[laravel::test(app = test_app)]
async fn pruning_removes_only_old_setups_that_never_connected(app: Application) -> laravel::Result<()> {
    app.freeze_second();
    let now = laravel::now().timestamp();
    let week_ago = now - 168.hours();
    let team = new_team().await?;
    let mut domains = Vec::new();
    for (name, state, activated_at, updated_at) in [
        ("old", State::NeedsAttention, None, week_ago),
        ("recent", State::NeedsAttention, None, week_ago + 1.second()),
        ("connected", State::NeedsAttention, Some(week_ago), week_ago),
        ("pending", State::PendingDns, None, week_ago),
    ] {
        let domain = team.add_custom_domain(&format!("{name}.example.com")).await?;
        db::table("cloud_domains")
            .filter(db::col("id").eq(domain.id))
            .update(db::values! {
                state: state,
                activated_at: activated_at,
                updated_at: updated_at,
                next_check_at: None::<Timestamp>,
            })
            .await?;
        domains.push(domain);
    }
    let states = async || -> laravel::Result<Vec<State>> {
        let mut states = Vec::new();
        for domain in &domains {
            states.push(Domain::find_or_fail(domain.id).await?.state);
        }

        Ok(states)
    };
    let events = event::fake();

    for days in ["0", "-1", "1.5", "week", "", "3651", "99999999999999"] {
        app.command(&format!("cloud-domains:prune --days='{days}'"))
            .await
            .assert_exit_code(1)
            .assert_error_output_contains("--days must be a whole number from 1 to 3650.");
    }
    app.command("cloud-domains:prune --days=3650")
        .await
        .assert_successful()
        .assert_error_output_contains("Removed 0 domains.");
    app.command("cloud-domains:prune")
        .await
        .assert_successful()
        .assert_error_output_contains("Removed 1 domain.");
    assert_eq!(
        states().await?,
        [
            State::Removing,
            State::NeedsAttention,
            State::NeedsAttention,
            State::PendingDns
        ]
    );

    app.command("cloud-domains:prune --days=6")
        .await
        .assert_error_output_contains("Removed 1 domain.");
    app.command("cloud-domains:prune --days=1")
        .await
        .assert_error_output_contains("Removed 0 domains.");
    assert_eq!(
        states().await?,
        [
            State::Removing,
            State::Removing,
            State::NeedsAttention,
            State::PendingDns
        ]
    );

    // Nothing was created on Laravel Cloud, so the normal removal only has to free the hostname.
    work(&app).await;
    app.assert_model_missing(&domains[0]).await;
    app.assert_model_missing(&domains[1]).await;
    events.assert_dispatched_times::<DomainRemoved>(2);
    events.assert_not_dispatched::<DomainDeactivated>();

    Ok(())
}

#[test]
fn a_wake_runs_just_after_a_minute_starts_and_never_waits_over_15_minutes() {
    for (now, due, expected) in [
        ("00:00:20", "00:00:20", Some("00:01:01")),
        ("00:00:20", "00:01:00", Some("00:01:01")),
        ("00:00:20", "00:01:00.000001", Some("00:02:01")),
        ("00:01:00", "00:01:00", Some("00:02:01")),
        ("00:05:20", "00:01:00", Some("00:06:01")),
        ("00:00:01", "00:15:00", Some("00:15:01")),
        // The delay would round up to 901 seconds.
        ("00:00:00.999999", "00:15:00", None),
        ("00:00:00", "00:15:00", None),
        ("00:00:30", "00:15:30", None),
        ("00:00:30", "01:00:30", None),
    ] {
        assert_eq!(wake_time(at(due), at(now)), expected.map(at), "{due} at {now}");
    }
}

#[laravel::test(app = test_app)]
async fn wakes_for_the_same_minute_are_queued_once(app: Application) -> laravel::Result<()> {
    app.travel_to(at("00:00:01"));
    wake_for(Some(at("00:15:00"))).await?;

    // The lock lasts longer than the longest delay.
    app.travel_to(at("00:14:59"));
    wake_for(Some(at("00:15:00"))).await?;
    assert_eq!(wakes().await?, ["00:15:01"]);

    app.travel_to(at("00:15:00"));
    work(&app).await;
    assert_eq!(wakes().await?, ["00:15:01"]);

    // A late worker still runs it. Nothing is due, so it queues nothing.
    app.travel_to(at("00:40:00"));
    work(&app).await;
    app.assert_database_empty("jobs").await;

    Ok(())
}

#[laravel::test(app = test_app)]
async fn a_wake_that_finds_work_queues_the_next_one(app: Application) -> laravel::Result<()> {
    app.travel_to(at("00:00:20"));
    let http = client::fake().with("*", 500);
    let team = new_team().await?;
    team.add_custom_domain("a.example.com").await?;
    team.add_custom_domain("b.example.com").await?;
    assert_eq!(wakes().await?, ["00:01:01"]);

    // The jobs that adding queued are lost, but their locks aren't.
    db::table("jobs")
        .filter(db::col("payload").like("%cloud-domains.process%"))
        .delete()
        .await?;
    app.travel_to(at("00:01:01"));
    work(&app).await;
    http.assert_nothing_sent();
    assert_eq!(wakes().await?, ["00:02:01"]);

    app.travel_to(at("00:06:20"));
    work(&app).await;

    // The checks failed, so they are due again in five minutes.
    http.assert_sent_count(2);
    assert_eq!(wakes().await?, ["00:07:01", "00:12:01"]);

    app.travel_to(at("00:07:01"));
    work(&app).await;
    assert_eq!(wakes().await?, ["00:12:01"]);

    Ok(())
}

#[laravel::test(app = test_app)]
async fn a_wake_is_queued_only_after_the_callers_transaction_commits(app: Application) -> laravel::Result<()> {
    app.travel_to(at("00:00:20"));
    let team = new_team().await?;

    let rolled_back: laravel::Result<()> = db::transaction(async |_| {
        add(&team).await?;
        assert!(wakes().await?.is_empty());

        Err(HostnameError::Invalid.into())
    })
    .await;
    assert!(rolled_back.is_err());
    assert!(wakes().await?.is_empty());

    // The rollback left no lock behind.
    let mut domain = db::transaction(async |_| {
        let domain = add(&team).await?;
        assert!(wakes().await?.is_empty());

        Ok(domain)
    })
    .await?;
    assert_eq!(wakes().await?, ["00:01:01"]);

    db::table("jobs").delete().await?;
    app.travel(1.minute());
    db::transaction(async |_| {
        domain.remove().await?;
        assert!(wakes().await?.is_empty());

        Ok(())
    })
    .await?;
    assert_eq!(wakes().await?, ["00:02:01"]);

    Ok(())
}

#[laravel::test(app = test_app)]
async fn asking_for_a_check_queues_a_wake(app: Application) -> laravel::Result<()> {
    app.travel_to(at("00:00:20"));
    let mut domain = add(&new_team().await?).await?;
    FakeCloud::new(&app).activate(&mut domain).await;
    db::table("jobs").delete().await?;
    app.travel_to(at("01:00:20"));

    domain.verify().await?;

    assert_eq!(wakes().await?, ["01:01:01"]);

    Ok(())
}

fn create_with_a_sync_queue() -> Application {
    configure()
        .refresh_database()
        .with_env("QUEUE_CONNECTION", "sync")
        .create()
}

#[laravel::test(app = create_with_a_sync_queue)]
async fn a_connection_that_ignores_delays_does_not_loop(app: Application) -> laravel::Result<()> {
    app.travel_to(at("00:00:20"));
    let _cloud = FakeCloud::new(&app);
    let team = new_team().await?;
    let queries = count_queries();

    let mut domains = Vec::new();
    for name in ["a", "b", "c"] {
        domains.push(team.add_custom_domain(&format!("{name}.example.com")).await?);
    }
    for domain in &mut domains {
        domain.refresh().await?;
        assert_eq!(domain.state, State::PendingDns);
    }

    // All of them are due at once.
    app.travel(20.minutes());
    app.command("cloud-domains:sync").await.assert_successful();
    for domain in &mut domains {
        domain.refresh().await?;
        assert_eq!(domain.next_check_at, Some(at("00:25:20")));
    }

    domains[0].remove().await?;
    app.assert_model_missing(&domains[0]).await;
    let queries = queries.load(Ordering::SeqCst);
    assert!(queries < 300, "{queries} queries");

    Ok(())
}

fn create_with_a_queue() -> Application {
    configure()
        .refresh_database()
        .with_env("CLOUD_DOMAINS_QUEUE", "domains")
        .create()
}

#[laravel::test(app = create_with_a_queue)]
async fn jobs_use_the_configured_queue(app: Application) -> laravel::Result<()> {
    add(&new_team().await?).await?;

    app.assert_database_has("jobs", json!({ "queue": "domains" })).await;

    Ok(())
}
