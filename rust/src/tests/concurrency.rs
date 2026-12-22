use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::db;
use laravel::event;
use laravel::http::client::{self, FakeHandler, Request};
use laravel::model::update;
use laravel::testing::prelude::*;
use serde_json::Value;
use tokio::runtime::Handle;
use tokio::sync::Barrier;
use tokio::task::{JoinSet, block_in_place};

use super::{add, cloud_answer, configure, database_url, fixture, new_team, test_app, work};
use crate::events::{DomainActivated, DomainDeactivated, DomainNeedsAttention};
use crate::lifecycle::CloudDomains;
use crate::{Domain, HostnameError, Reason, State};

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
        parallel_workers_make_one_attempt(&app).await?;
        a_removal_inside_a_transaction_sees_other_changes(&app).await?;
    }

    Ok(())
}

async fn reset() -> laravel::Result<()> {
    db::table("cloud_domains").delete().await?;
    db::table("jobs").delete().await?;

    Ok(())
}

async fn parallel_owners_get_a_hostname_only_once(app: &Application) -> laravel::Result<()> {
    let mut teams = Vec::new();
    app.scope(async || {
        reset().await?;
        for _ in 0..WORKERS {
            teams.push(new_team().await?);
        }

        Ok::<_, laravel::Error>(())
    })
    .await?;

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
    app.assert_database_count("jobs", 1).await;

    Ok(())
}

async fn parallel_requests_make_one_domain_per_owner(app: &Application) -> laravel::Result<()> {
    let team = app
        .scope(async || {
            reset().await?;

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
    app.assert_database_count("jobs", 1).await;

    Ok(())
}

async fn parallel_workers_make_one_attempt(app: &Application) -> laravel::Result<()> {
    let (domain, http) = app
        .scope(async || {
            reset().await?;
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
        reset().await?;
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
