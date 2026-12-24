mod concurrency;
mod domains;
mod fixtures;
mod requests;
mod scenarios;

use std::path::Path;

use laravel::db::{self, col};
use laravel::foundation::ApplicationBuilder;
use laravel::http::Method;
use laravel::http::client::{self, FakeHandler, Request};
use laravel::model::{create, model};
use laravel::str::Uuid;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{CloudDomainsServiceProvider, Cloudflare, Domain, DomainOptions, HasCustomDomains, WwwRedirect, resolve};

laravel::db::migrations!(fn migrations = "src/tests/migrations");

const SECRET: &str = "secret-api-token";

#[model]
pub struct Team {
    pub id: i64,
    pub name: Option<String>,
}

impl HasCustomDomains for Team {}

/// A model with a UUID key and a morph name of its own.
#[model(morph = "website")]
pub struct Site {
    #[key]
    pub uuid: Uuid,
    pub name: Option<String>,
}

impl HasCustomDomains for Site {}

/// A model whose keys look the same as a team's.
#[model(table = "teams", morph = "account")]
pub struct Account {
    pub id: i64,
}

impl HasCustomDomains for Account {}

const WILDCARD: DomainOptions = DomainOptions {
    wildcard: true,
    ..PLAIN
};
const WITH_WWW: DomainOptions = DomainOptions {
    www_redirect: Some(WwwRedirect::WwwToRoot),
    ..PLAIN
};
const ZERO_DOWNTIME: DomainOptions = DomainOptions {
    zero_downtime: true,
    ..PLAIN
};
const PLAIN: DomainOptions = DomainOptions {
    zero_downtime: false,
    cloudflare: Cloudflare::None,
    www_redirect: None,
    wildcard: false,
};

fn database_url() -> String {
    std::env::var("TEST_DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned())
}

/// Queues jobs in the database, so that each test decides when they run.
fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(CloudDomainsServiceProvider);
        })
        .with_migrations(migrations())
        .with_envs([
            ("APP_URL", "https://app.example.net"),
            ("DATABASE_URL", &database_url()),
            ("QUEUE_CONNECTION", "database"),
            ("LARAVEL_CLOUD_API_TOKEN", SECRET),
            ("LARAVEL_CLOUD_ENVIRONMENT_ID", "env-1"),
        ])
}

fn test_app() -> Application {
    configure().refresh_database().create()
}

async fn work(app: &Application) {
    app.command("queue:work --stop-when-empty").await.assert_successful();
    app.assert_database_empty("failed_jobs").await;
    // A failed attempt waits here to be tried again. Only wakes that haven't run yet may be left.
    let new_wake = col("payload").like("%cloud-domains.wake%") & col("attempts").eq(0);
    let left: Vec<String> = db::table("jobs")
        .filter(!new_wake)
        .pluck("payload")
        .await
        .expect("the jobs");
    assert!(left.is_empty(), "{left:?}");
}

/// When the queued wakes will run.
async fn wakes() -> laravel::Result<Vec<String>> {
    let times: Vec<Timestamp> = db::table("jobs")
        .filter(col("payload").like("%cloud-domains.wake%"))
        .order_by("available_at")
        .pluck("available_at")
        .await?;

    Ok(times.iter().map(|time| time.strftime("%H:%M:%S").to_string()).collect())
}

fn at(time: &str) -> Timestamp {
    format!("2026-01-01T{time}Z").parse().expect("a time")
}

async fn new_team() -> laravel::Result<Team> {
    create!(Team {}).await
}

async fn add(team: &Team) -> laravel::Result<Domain> {
    Ok(team.add_custom_domain("portal.example.com").await?)
}

async fn resolved_owner(hostname: &str) -> laravel::Result<Option<i64>> {
    Ok(resolve::<Team>(hostname).await?.map(|(_, team)| team.id))
}

/// Reads a file from the repository, or returns `None` because the crate doesn't include it.
fn fixture<T: DeserializeOwned>(name: &str) -> Option<T> {
    let shared = Path::new(env!("CARGO_MANIFEST_DIR")).join("../shared");
    if !shared.exists() {
        return None;
    }
    let contents = std::fs::read(shared.join("fixtures").join(name)).expect("the fixture exists");

    Some(serde_json::from_slice(&contents).expect("the fixture is valid"))
}

/// Answers with a file in shared/fixtures/cloud.
fn cloud_answer(name: &str) -> FakeHandler {
    let body: Value = fixture(&format!("cloud/{name}.json")).expect("the shared fixtures");
    let status = match name {
        "error-hostname" => 422,
        "error-key-unavailable" => 409,
        _ => 200,
    };

    client::response().status(status).json(body).into()
}

fn operation(request: &Request) -> &'static str {
    let path = request.url().split('?').next().unwrap_or_default();

    match *request.method() {
        Method::POST if path.ends_with("/verify") => "verify",
        Method::POST => "create",
        Method::DELETE => "delete",
        _ if path.contains("/api/environments/") => "list",
        _ => "get",
    }
}
