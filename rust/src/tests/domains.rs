use laravel::db;
use laravel::event;
use laravel::http::client;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};

use super::{Account, SECRET, Site, Team, add, configure, new_team, resolved_owner, test_app, work};
use crate::events::{DomainActivated, DomainDeactivated, DomainRemoved};
use crate::lifecycle::CloudDomains;
use crate::testing::FakeCloud;
use crate::{
    CloudDomainsConfig, Domain, HasCustomDomains, HostnameError, NotConfigured, OperatorError, Reason, State, resolve,
};

fn hostname_error(result: laravel::Result<Domain>) -> Option<HostnameError> {
    result.err()?.downcast_ref().copied()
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
    app.assert_database_empty("cloud_domains").await;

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

    Ok(())
}

fn create_with_a_route() -> Application {
    configure()
        .refresh_database()
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/", async |request: laravel::http::Request| {
                    let found = resolve::<Team>(&request.host()).await?;

                    Ok::<_, laravel::Error>(found.map_or("unknown".to_owned(), |(domain, _)| domain.hostname))
                });
            });
        })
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

#[laravel::test(app = test_app)]
async fn the_sync_runs_every_minute(app: Application) {
    app.command("schedule:list")
        .await
        .assert_successful()
        .assert_output_contains("cloud-domains:sync")
        .assert_output_contains("* * * * *");
}

#[laravel::test]
async fn missing_settings_are_reported() -> laravel::Result<()> {
    for setting in ["LARAVEL_CLOUD_API_TOKEN", "LARAVEL_CLOUD_ENVIRONMENT_ID"] {
        for value in ["", " \t "] {
            let app = configure().refresh_database().with_env(setting, value).create();

            app.scope(async || {
                app.command("cloud-domains:sync")
                    .await
                    .assert_failed()
                    .assert_error_output_contains("LARAVEL_CLOUD_API_TOKEN");
                app.command("cloud-domains:status")
                    .await
                    .assert_failed()
                    .assert_output_contains("Missing");

                let error = add(&new_team().await?).await.expect_err("a missing setting");
                assert!(error.is::<NotConfigured>(), "{error:?}");
                app.assert_database_empty("cloud_domains").await;
                app.assert_database_empty("jobs").await;

                Ok::<_, laravel::Error>(())
            })
            .await?;
        }
    }

    Ok(())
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
