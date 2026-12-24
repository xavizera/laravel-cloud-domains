use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};

use laravel::event::Event;
use laravel::http::client::{self, FakeHandler, Request};
use laravel::model::create;
use laravel::str::Uuid;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde::Deserialize;
use serde_json::Value;

use super::{Team, cloud_answer, configure, fixture, operation, resolved_owner, work};
use crate::cloud::{Client, Cloud};
use crate::events::{
    DomainActivated, DomainDeactivated, DomainNeedsAttention, DomainNeedsOperator, DomainPreVerified, DomainRemoved,
};
use crate::lifecycle::CloudDomains;
use crate::{
    AddDomainError, CloudDomainsConfig, Domain, DomainOptions, HasCustomDomains, HostnameError, OperatorError, Reason,
    State,
};

#[derive(Deserialize)]
struct File {
    environment: String,
    scenarios: Vec<Scenario>,
}

#[derive(Deserialize)]
struct Scenario {
    name: String,
    steps: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    Add(Add),
    Cloud(BTreeMap<String, Vec<Value>>),
    Sync(serde::de::IgnoredAny),
    Work(serde::de::IgnoredAny),
    Verify(String),
    Remove(String),
    Orphan(String),
    Environment(String),
    Travel(i64),
    Expect(Expect),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Add {
    owner: String,
    hostname: String,
    r#as: Option<String>,
    #[serde(default)]
    options: DomainOptions,
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Expect {
    #[serde(default)]
    claims: BTreeMap<String, Option<Claim>>,
    #[serde(default)]
    statuses: BTreeMap<String, [Option<String>; 3]>,
    /// The purposes of each claim's DNS records.
    #[serde(default)]
    records: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    resolves_to: BTreeMap<String, Option<String>>,
    #[serde(default)]
    events: Vec<String>,
    #[serde(default)]
    requests: Vec<String>,
    keys: Option<usize>,
    same: Option<Vec<String>>,
}

#[derive(Debug, PartialEq, Deserialize)]
struct Claim {
    state: State,
    reason: Option<Reason>,
    operator_error: Option<OperatorError>,
}

/// What happened since the last `expect`, and the answers that are left.
#[derive(Default)]
struct Log {
    responses: BTreeMap<String, VecDeque<Value>>,
    events: Vec<&'static str>,
    requests: Vec<&'static str>,
    keys: BTreeSet<String>,
    unexpected: Vec<&'static str>,
}

type SharedLog = Arc<Mutex<Log>>;

#[laravel::test]
async fn scenarios() {
    let Some(file) = fixture::<File>("scenarios.json") else {
        return;
    };

    assert!(!file.scenarios.is_empty());
    for scenario in file.scenarios {
        println!("{}", scenario.name);
        let log = SharedLog::default();
        let app = create_app(&log);

        // The error names the step, so the scenario and the step both show on a failure.
        app.scope(async || run(&app, &log, &file.environment, scenario.steps).await)
            .await
            .unwrap_or_else(|error| panic!("{}: {error:?}", scenario.name));
    }
}

fn create_app(log: &SharedLog) -> Application {
    let log = Arc::clone(log);

    configure()
        .refresh_database()
        .with_events(move |events, _| {
            macro_rules! record {
                ($event:ident) => {
                    let log = Arc::clone(&log);
                    events.listen(move |_: Event<$event>| {
                        log.lock().unwrap().events.push(stringify!($event));

                        std::future::ready(())
                    });
                };
            }

            record!(DomainPreVerified);
            record!(DomainActivated);
            record!(DomainDeactivated);
            record!(DomainNeedsAttention);
            record!(DomainNeedsOperator);
            record!(DomainRemoved);
        })
        .create()
}

async fn run(app: &Application, log: &SharedLog, environment: &str, steps: Vec<Value>) -> laravel::Result<()> {
    app.travel_to("2026-01-01T00:00:00Z".parse::<Timestamp>()?);
    set_environment(app, environment);
    let answers = Arc::clone(log);
    let _http = client::fake().with("*", move |request: &Request| respond(&answers, request));
    let mut claims = BTreeMap::new();

    for (index, step) in steps.into_iter().enumerate() {
        println!("  {}: {step}", index + 1);
        run_step(app, log, &mut claims, serde_json::from_value(step)?).await?;

        assert!(
            log.lock().unwrap().unexpected.is_empty(),
            "requests without a queued response"
        );
    }
    for (operation, unused) in &log.lock().unwrap().responses {
        assert!(unused.is_empty(), "unused {operation} responses: {unused:?}");
    }

    Ok(())
}

async fn run_step(
    app: &Application,
    log: &SharedLog,
    claims: &mut BTreeMap<String, Uuid>,
    step: Step,
) -> laravel::Result<()> {
    match step {
        Step::Add(step) => {
            let id = owner_id(&step.owner);
            let team = Team::first_or_create(Team::id.eq(id), create!(Team { .. })).await?;

            match (
                team.add_custom_domain_with(&step.hostname, step.options).await,
                step.error.as_deref(),
            ) {
                (Ok(domain), None) => {
                    claims.extend(step.r#as.map(|name| (name, domain.id)));
                }
                (Err(error), Some(code)) => {
                    let expected = match code {
                        "hostname_unavailable" => HostnameError::Unavailable,
                        "invalid_hostname" => HostnameError::Invalid,
                        "reserved_hostname" => HostnameError::Reserved,
                        _ => panic!("unknown error code {code}"),
                    };
                    assert!(
                        matches!(error, AddDomainError::Hostname(error) if error == expected),
                        "{error:?}"
                    );
                }
                (result, expected) => panic!("got {result:?}, want error {expected:?}"),
            }
        }
        Step::Cloud(responses) => {
            let mut log = log.lock().unwrap();
            for (operation, responses) in responses {
                log.responses.entry(operation).or_default().extend(responses);
            }
        }
        Step::Sync(_) => {
            app.command("cloud-domains:sync").await.assert_successful();
            work(app).await;
        }
        Step::Work(_) => work(app).await,
        Step::Verify(name) => {
            Domain::find_or_fail(claims[&name]).await?.verify().await?;
            work(app).await;
        }
        Step::Remove(name) => {
            Domain::find_or_fail(claims[&name]).await?.remove().await?;
            work(app).await;
        }
        Step::Orphan(owner) => {
            Team::find_or_fail(owner_id(&owner)).await?.delete().await?;
        }
        Step::Environment(environment) => set_environment(app, &environment),
        Step::Travel(minutes) => {
            app.travel(minutes.minutes());
        }
        Step::Expect(expected) => expect(log, claims, expected).await?,
    }

    Ok(())
}

async fn expect(log: &SharedLog, claims: &BTreeMap<String, Uuid>, expected: Expect) -> laravel::Result<()> {
    if let Some(same) = expected.same {
        let ids: BTreeSet<_> = same.iter().map(|name| claims[name]).collect();
        assert_eq!(ids.len(), 1, "{same:?} are the same claim");

        return Ok(());
    }

    for (name, claim) in expected.claims {
        let found = Domain::find(claims[&name]).await?.map(|domain| Claim {
            state: domain.state,
            reason: domain.reason,
            operator_error: domain.operator_error,
        });
        assert_eq!(found, claim, "claim {name}");
    }
    for (name, statuses) in expected.statuses {
        let domain = Domain::find(claims[&name]).await?.expect("the claim");
        let found = [domain.hostname_status, domain.ssl_status, domain.origin_status];
        assert_eq!(found, statuses, "statuses of {name}");
    }
    for (name, purposes) in expected.records {
        let domain = Domain::find(claims[&name]).await?.expect("the claim");
        let found: Vec<_> = domain.dns_records().iter().map(|record| &record.purpose).collect();
        assert_eq!(found, purposes.iter().collect::<Vec<_>>(), "records of {name}");
    }
    for (hostname, owner) in expected.resolves_to {
        let resolved = resolved_owner(&hostname).await?.map(|id| format!("team:{id}"));
        assert_eq!(resolved, owner, "owner of {hostname}");
    }

    let mut log = log.lock().unwrap();
    assert_eq!(std::mem::take(&mut log.events), expected.events, "events");
    assert_eq!(std::mem::take(&mut log.requests), expected.requests, "requests");
    if let Some(keys) = expected.keys {
        assert_eq!(log.keys.len(), keys, "idempotency keys");
    }

    Ok(())
}

fn respond(log: &SharedLog, request: &Request) -> FakeHandler {
    let name = operation(request);
    let mut log = log.lock().unwrap();
    log.requests.push(name);
    if name == "create" {
        let key = request
            .header("idempotency-key")
            .expect("an idempotency key")
            .to_owned();
        log.keys.insert(key);
    }

    match log.responses.get_mut(name).and_then(VecDeque::pop_front) {
        Some(Value::Number(status)) => {
            let status: u16 = status
                .as_u64()
                .and_then(|status| status.try_into().ok())
                .expect("a status");

            client::response().status(status).into()
        }
        Some(Value::String(answer)) if answer == "timeout" => client::failed_connection(),
        Some(Value::String(answer)) => cloud_answer(&answer),
        _ => {
            log.unexpected.push(name);

            500.into()
        }
    }
}

fn set_environment(app: &Application, environment: &str) {
    let mut config = app.config().section::<CloudDomainsConfig>().clone();
    environment.clone_into(&mut config.environment);
    let cloud = Cloud::Live(Client::new(&config.token));

    app.swap(CloudDomains::with(config, &app.config().app.url, cloud));
}

fn owner_id(owner: &str) -> i64 {
    owner.trim_start_matches("team:").parse().expect("a team")
}
