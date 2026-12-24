use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use laravel::db;
use laravel::event;
use laravel::http::client::{self, FakeHandler, Request};
use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::Value;
use tokio::runtime::Handle;
use tokio::sync::Barrier;
use tokio::task::{JoinSet, block_in_place};

use super::{
    PLAIN, Team, WILDCARD, WITH_WWW, add, cloud_answer, configure, database_url, fixture, new_team, test_app, work,
};
use crate::events::{DomainActivated, DomainDeactivated, DomainNeedsAttention, DomainNeedsOperator};
use crate::lifecycle::CloudDomains;
use crate::testing::FakeCloud;
use crate::{Domain, HasCustomDomains, HostnameError, OperatorError, Reason, State};

/// Runs a change in the middle of a request, as another worker would.
fn meanwhile(change: impl Future<Output = laravel::Result<()>>) {
    block_in_place(|| Handle::current().block_on(change)).expect("the change works");
}

fn cloud_id(name: &str) -> String {
    let answer: Value = fixture(&format!("cloud/{name}.json")).expect("the shared fixtures");

    answer["data"]["id"].as_str().expect("an ID").to_owned()
}

fn has_fixtures() -> bool {
    fixture::<Value>("scenarios.json").is_some()
}

async fn remove(domain: Domain) -> laravel::Result<()> {
    let mut other = domain;

    other.remove().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removal_during_the_create_request_wins() -> laravel::Result<()> {
    if !has_fixtures() {
        return Ok(());
    }
    let app = test_app();

    app.scope(async || {
        let mut domain = add(&new_team().await?).await?;
        let requests = AtomicUsize::new(0);
        let read = domain.clone();
        let http = client::fake().with("*", move |request: &Request| {
            if requests.fetch_add(1, Ordering::SeqCst) == 0 {
                meanwhile(remove(read.clone()));
            }

            if request.method() == laravel::http::Method::DELETE {
                FakeHandler::from(204)
            } else {
                cloud_answer("domain-pending")
            }
        });

        CloudDomains::resolve().await?.process(&mut domain).await?;

        domain.refresh().await?;
        assert_eq!((domain.state, &domain.cloud_id), (State::Removing, &None));

        work(&app).await;

        let sent: Vec<_> = http
            .sent()
            .iter()
            .map(|request| {
                format!(
                    "{} {}",
                    request.method(),
                    request.header("idempotency-key").unwrap_or_default()
                )
            })
            .collect();
        let create = format!("POST {}-1", domain.id);
        assert_eq!(sent, [create.as_str(), &create, "DELETE "]);
        app.assert_model_missing(&domain).await;

        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removal_during_a_poll_wins() -> laravel::Result<()> {
    if !has_fixtures() {
        return Ok(());
    }
    let app = test_app();

    app.scope(async || {
        let mut domain = add(&new_team().await?).await?;
        update!(domain {
            state: State::PendingDns,
            cloud_id: cloud_id("domain-verified")
        })
        .await?;
        let events = event::fake();
        let read = domain.clone();
        let http = client::fake().with("*", move |_: &Request| {
            meanwhile(remove(read.clone()));

            cloud_answer("list-verified")
        });

        CloudDomains::resolve().await?.poll().await?;

        domain.refresh().await?;
        assert_eq!(domain.state, State::Removing);
        events.assert_not_dispatched::<DomainActivated>();
        http.assert_sent_count(1);

        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_poll_does_not_report_the_same_loss_of_readiness_twice() -> laravel::Result<()> {
    if !has_fixtures() {
        return Ok(());
    }
    let app = test_app();

    app.scope(async || {
        let mut domain = add(&new_team().await?).await?;
        update!(domain {
            state: State::Active,
            cloud_id: cloud_id("domain-verified")
        })
        .await?;
        let events = event::fake();
        let _http = client::fake().with("*", move |_: &Request| {
            let mut other = domain.clone();
            meanwhile(async move {
                update!(other {
                    reason: Reason::NotReady
                })
                .await
            });

            cloud_answer("list-origin-lost")
        });

        CloudDomains::resolve().await?.poll().await?;
        events.assert_not_dispatched::<DomainNeedsAttention>();

        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_poll_does_not_report_the_same_operator_error_twice() -> laravel::Result<()> {
    let app = test_app();

    app.scope(async || {
        for (recorded, reports) in [(OperatorError::Unauthorized, 0), (OperatorError::RequestRejected, 1)] {
            let mut domain = add(&new_team().await?).await?;
            update!(domain {
                state: State::Active,
                cloud_id: "domain-1".to_owned()
            })
            .await?;
            let events = event::fake();
            let read = domain.clone();
            let _http = client::fake().with("*", move |_: &Request| {
                let mut other = read.clone();
                meanwhile(async move {
                    update!(other {
                        operator_error: recorded
                    })
                    .await
                });

                FakeHandler::from(401)
            });

            CloudDomains::resolve().await?.poll().await?;

            events.assert_dispatched_times::<DomainNeedsOperator>(reports);
            domain.refresh().await?;
            assert_eq!(domain.operator_error, Some(OperatorError::Unauthorized));
            domain.delete().await?;
        }

        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pruning_keeps_a_setup_that_was_retried_after_it_was_selected() -> laravel::Result<()> {
    let app = test_app();

    app.scope(async || {
        let mut domain = add(&new_team().await?).await?;
        FakeCloud::new(&app).fail(&mut domain).await;
        app.travel(8.days());

        let retried = Arc::new(AtomicBool::new(false));
        let (seen, read) = (Arc::clone(&retried), domain.clone());
        db::listen(move |query| {
            if query.sql.contains("activated_at") && query.read && !seen.swap(true, Ordering::SeqCst) {
                let mut other = read.clone();
                meanwhile(async move { other.verify().await });
            }
        });

        app.command("cloud-domains:prune")
            .await
            .assert_successful()
            .assert_error_output_contains("Removed 0 domains.");

        assert!(retried.load(Ordering::SeqCst));
        domain.refresh().await?;
        assert_eq!(domain.state, State::Provisioning);

        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_readiness_change_does_not_hide_a_confirmed_deletion() -> laravel::Result<()> {
    let app = test_app();

    app.scope(async || {
        let mut domain = add(&new_team().await?).await?;
        update!(domain {
            state: State::Active,
            cloud_id: "domain-1".to_owned()
        })
        .await?;
        let events = event::fake();
        let read = domain.clone();
        let _http = client::fake()
            .with("*/domains/domain-1", move |_: &Request| {
                let mut other = read.clone();
                meanwhile(async move {
                    update!(other {
                        reason: Reason::NotReady
                    })
                    .await
                });
                FakeHandler::from(404)
            })
            .with("*", json!({ "data": [] }));

        CloudDomains::resolve().await?.poll().await?;

        domain.refresh().await?;
        assert_eq!(domain.state, State::NeedsAttention);
        assert_eq!(domain.reason, Some(Reason::SetupFailed));
        events.assert_dispatched_times::<DomainDeactivated>(1);
        events.assert_dispatched_times::<DomainNeedsAttention>(1);

        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_poll_cannot_touch_a_restarted_setup() -> laravel::Result<()> {
    if !has_fixtures() {
        return Ok(());
    }
    let app = test_app();

    app.scope(async || {
        let mut domain = add(&new_team().await?).await?;
        update!(domain {
            state: State::PendingDns,
            cloud_id: cloud_id("domain-failed")
        })
        .await?;
        let read = domain.clone();
        let http = client::fake().with("*", move |_: &Request| {
            let mut other = read.clone();
            meanwhile(async move {
                update!(other {
                    attempt: 2,
                    cloud_id: "new"
                })
                .await
            });

            cloud_answer("list-failed")
        });

        CloudDomains::resolve().await?.poll().await?;

        domain.refresh().await?;
        assert_eq!(
            (domain.state, domain.reason, domain.attempt),
            (State::PendingDns, None, 2)
        );
        http.assert_sent_count(1);

        Ok(())
    })
    .await
}

#[laravel::test(app = test_app)]
async fn a_stale_job_cannot_touch_a_new_claim(_app: Application) -> laravel::Result<()> {
    let http = client::fake();
    let mut stale = add(&new_team().await?).await?;
    stale.clone().delete().await?;
    let mut added = add(&new_team().await?).await?;

    CloudDomains::resolve().await?.process(&mut stale).await?;

    added.refresh().await?;
    assert_eq!((added.state, added.create_sent_at), (State::Provisioning, None));
    http.assert_nothing_sent();

    Ok(())
}

const WORKERS: usize = 8;

/// Commits for real, so that several connections see each other's changes. It drops every table in
/// the test database, so only one test at a time may use it.
async fn shared_app() -> Option<Application> {
    if database_url().starts_with("sqlite") || !has_fixtures() {
        return None;
    }

    let app = configure().create();
    app.command("migrate:fresh --force").await.assert_successful();

    Some(app)
}

/// Starts every worker at the same time, and returns their results.
async fn parallel<T, F>(app: &Application, work: impl Fn(usize) -> F) -> Vec<laravel::Result<T>>
where
    T: Send + 'static,
    F: Future<Output = laravel::Result<T>> + Send + 'static,
{
    let start = Arc::new(Barrier::new(WORKERS));
    let mut workers = JoinSet::new();
    for worker in 0..WORKERS {
        let (app, start, work) = (app.clone(), Arc::clone(&start), work(worker));

        workers.spawn(async move {
            start.wait().await;

            app.scope(async move || work.await).await
        });
    }

    workers.join_all().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_work_stays_correct() -> laravel::Result<()> {
    let Some(app) = shared_app().await else { return Ok(()) };

    for _ in 0..5 {
        parallel_owners_get_a_hostname_only_once(&app).await?;
        parallel_requests_make_one_domain_per_owner(&app).await?;
        only_one_of_two_overlapping_domains_is_added(&app).await?;
        parallel_owners_get_different_hostnames(&app).await?;
        an_add_inside_a_transaction_sees_other_changes(&app).await?;
        adding_a_wildcard_does_not_block_unrelated_domains(&app).await?;
        parallel_workers_make_one_attempt(&app).await?;
        a_removal_inside_a_transaction_sees_other_changes(&app).await?;
    }

    Ok(())
}

async fn reset(app: &Application) -> laravel::Result<()> {
    db::table("cloud_domains").delete().await?;
    db::table("jobs").delete().await?;
    // The deleted wakes still hold the locks of their minutes.
    app.travel(1.hour());

    Ok(())
}

/// Makes a team for each worker.
async fn reset_with_teams(app: &Application) -> laravel::Result<Vec<Team>> {
    app.scope(async || {
        reset(app).await?;
        let mut teams = Vec::new();
        for _ in 0..WORKERS {
            teams.push(new_team().await?);
        }

        Ok(teams)
    })
    .await
}

/// Counts the jobs that create a domain, and the wakes.
async fn queued_jobs() -> laravel::Result<[u64; 2]> {
    let jobs = |name: &str| db::table("jobs").filter(db::col("payload").like(format!("%{name}%")));

    Ok([
        jobs("cloud-domains.process").count().await?,
        jobs("cloud-domains.wake").count().await?,
    ])
}

async fn parallel_owners_get_a_hostname_only_once(app: &Application) -> laravel::Result<()> {
    let teams = reset_with_teams(app).await?;

    let results = parallel(app, |worker| {
        let team = teams[worker].clone();

        async move { add(&team).await }
    })
    .await;

    let mut refused = 0;
    for error in results.into_iter().filter_map(Result::err) {
        assert_eq!(error.downcast_ref(), Some(&HostnameError::Unavailable), "{error:?}");
        refused += 1;
    }
    assert_eq!(refused, WORKERS - 1);
    app.assert_database_count("cloud_domains", 1).await;
    assert_eq!(app.scope(queued_jobs).await?, [1, 1]);

    Ok(())
}

/// Adds a pair of hostnames that overlap, each for half of the workers.
async fn only_one_of_two_overlapping_domains_is_added(app: &Application) -> laravel::Result<()> {
    for pair in [
        [("example.com", WILDCARD), ("shop.example.com", PLAIN)],
        [("example.com", WILDCARD), ("a.b.example.com", WILDCARD)],
        [("example.com", WITH_WWW), ("www.example.com", PLAIN)],
    ] {
        let teams = reset_with_teams(app).await?;

        let results = parallel(app, |worker| {
            let team = teams[worker].clone();
            let (hostname, options) = pair[worker % 2];

            async move { Ok(team.add_custom_domain_with(hostname, options).await?) }
        })
        .await;

        let added = results.iter().filter(|result| result.is_ok()).count();
        assert_eq!(added, 1, "{pair:?}");
        for error in results.into_iter().filter_map(Result::err) {
            assert_eq!(error.downcast_ref(), Some(&HostnameError::Unavailable), "{error:?}");
        }
        app.assert_database_count("cloud_domains", 1).await;
        assert_eq!(app.scope(queued_jobs).await?, [1, 1]);
    }

    Ok(())
}

/// The locking reads of an add also lock the gaps between rows on MySQL and MariaDB. That must not
/// make unrelated adds fail.
async fn parallel_owners_get_different_hostnames(app: &Application) -> laravel::Result<()> {
    let teams = reset_with_teams(app).await?;

    for round in 0..3 {
        for result in parallel(app, |worker| {
            let team = teams[worker].clone();
            let hostname = format!("portal.example-{round}-{worker}.com");
            let options = [WILDCARD, PLAIN, WITH_WWW][worker % 3];

            async move { Ok(team.add_custom_domain_with(&hostname, options).await?) }
        })
        .await
        {
            result?;
        }
    }
    app.assert_database_count("cloud_domains", 3 * WORKERS as u64).await;

    Ok(())
}

/// Another owner adds a wildcard after the caller's transaction took its snapshot. MariaDB fails the
/// transaction, so that the application tries it again.
async fn an_add_inside_a_transaction_sees_other_changes(app: &Application) -> laravel::Result<()> {
    let teams = reset_with_teams(app).await?;

    app.scope(async || {
        let added = db::transaction(async |_| {
            assert_eq!(Domain::query().count().await?, 0);
            let (other_app, other) = (app.clone(), teams[0].clone());
            tokio::spawn(async move {
                other_app
                    .scope(async move || other.add_custom_domain_with("example.com", WILDCARD).await)
                    .await
            })
            .await??;

            Ok(teams[1].add_custom_domain("shop.example.com").await?)
        })
        .await;

        let error = added.expect_err("the wildcard covers it");
        if database_url().starts_with("mariadb") {
            assert!(error.to_string().contains("Record has changed"), "{error:?}");
        } else {
            assert_eq!(error.downcast_ref(), Some(&HostnameError::Unavailable), "{error:?}");
        }
        assert_eq!(Domain::query().count().await?, 1);

        Ok(())
    })
    .await
}

/// The search below a wildcard reads every hostname. It must not lock the rows that jobs change.
async fn adding_a_wildcard_does_not_block_unrelated_domains(app: &Application) -> laravel::Result<()> {
    if database_url().starts_with("mariadb") {
        // MariaDB reads the rows, not only the index, when it repeats a prepared statement.
        return Ok(());
    }

    let teams = reset_with_teams(app).await?;

    app.scope(async || {
        let mut domain = teams[0].add_custom_domain("portal.example.com").await?;

        db::transaction(async |_| {
            teams[1].add_custom_domain_with("example.org", WILDCARD).await?;
            let (other_app, mut other) = (app.clone(), domain.clone());
            let change = tokio::spawn(async move { other_app.scope(async move || other.remove().await).await });

            tokio::time::timeout(Duration::from_secs(5), change)
                .await
                .expect("the change doesn't wait for the transaction")?
        })
        .await?;

        domain.refresh().await?;
        assert_eq!(domain.state, State::Removing);

        Ok(())
    })
    .await
}

async fn parallel_requests_make_one_domain_per_owner(app: &Application) -> laravel::Result<()> {
    let team = app
        .scope(async || {
            reset(app).await?;

            new_team().await
        })
        .await?;

    for result in parallel(app, |_| {
        let team = team.clone();

        async move { add(&team).await }
    })
    .await
    {
        result?;
    }
    app.assert_database_count("cloud_domains", 1).await;
    assert_eq!(app.scope(queued_jobs).await?, [1, 1]);

    Ok(())
}

async fn parallel_workers_make_one_attempt(app: &Application) -> laravel::Result<()> {
    let (domain, http) = app
        .scope(async || {
            reset(app).await?;
            let http = client::fake().with("*", cloud_answer("domain-pending"));

            Ok::<_, laravel::Error>((add(&new_team().await?).await?, http))
        })
        .await?;

    for result in parallel(app, |_| {
        let mut own = domain.clone();

        async move { CloudDomains::resolve().await?.process(&mut own).await }
    })
    .await
    {
        result?;
    }

    // Repeating the request is safe, because every worker sends the same key.
    let key = format!("{}-1", domain.id);
    assert!(!http.sent().is_empty());
    assert!(
        http.sent()
            .iter()
            .all(|request| request.header("idempotency-key") == Some(key.as_str()))
    );
    let state = app.scope(async || Domain::find_or_fail(domain.id).await).await?.state;
    assert_eq!(state, State::PendingDns);

    Ok(())
}

/// On MySQL, a transaction keeps reading rows as they were when it started. The removal has to see
/// the change anyway. MariaDB fails the transaction instead, so that the application tries it again.
async fn a_removal_inside_a_transaction_sees_other_changes(app: &Application) -> laravel::Result<()> {
    app.scope(async || {
        reset(app).await?;
        let mut domain = add(&new_team().await?).await?;
        let id = domain.id;

        let removed = db::transaction(async |_| {
            Domain::find_or_fail(id).await?;
            db::default_connection()?
                .outside_transaction()
                .table("cloud_domains")
                .filter(db::col("id").eq(id))
                .update(db::values! { "state": "active" })
                .await?;

            domain.remove().await
        })
        .await;

        let state = Domain::find_or_fail(id).await?.state;
        match removed {
            Err(error) if database_url().starts_with("mariadb") => {
                assert!(error.to_string().contains("Record has changed"), "{error:?}");
                assert_eq!(state, State::Active);
            }
            result => {
                result?;
                assert_eq!(state, State::Removing);
            }
        }

        Ok(())
    })
    .await
}
