# Laravel Cloud Domains for Laravel Rust

Let your customers connect their own domains to your multi-tenant [Laravel Rust](https://laravel.com/rust) application on [Laravel Cloud](https://cloud.laravel.com).

```rust,ignore
let domain = team.add_custom_domain("portal.example.com").await?;

domain.dns_records(); // What your customer has to publish, once a job has created the domain
```

> [!NOTE]
> This is an early, community-maintained package. It isn't an official Laravel product, and its API may change before version 1.0. Connecting, moving and removing domains, and the [domain options](#choose-how-it-connects), have been tested on Laravel Cloud.

## Requirements

- Rust 1.99 and Laravel Rust 0.5
- An application on Laravel Cloud, with [the scheduler running, and a queue worker or a managed queue](#run-the-scheduler-and-a-queue)
- MySQL, MariaDB, PostgreSQL or SQLite

## Installation

```bash
cargo add laravel-cloud-domains
```

Add the service provider to `src/app.rs`:

```rust,no_run
use laravel::Application;
use laravel_cloud_domains::CloudDomainsServiceProvider;

# let _ =
Application::configure()
    .with_providers(|providers| {
        providers.add(CloudDomainsServiceProvider);
    })
# ;
```

Then implement `HasCustomDomains` for each model that owns domains. Their keys may be integers, UUIDs, ULIDs or strings:

```rust
use laravel::model::model;
use laravel_cloud_domains::HasCustomDomains;

#[model]
pub struct Team {
    pub id: i64,
    pub name: String,
}

impl HasCustomDomains for Team {}
```

Then run `migrate`, which creates the `cloud_domains` and `cloud_domain_locks` tables.

### Upgrading

After you update the package, run `migrate` before the new version handles requests or jobs, because it needs the new columns. Your domains keep working as they did, and the previous version can still add domains until you replace it. Use the options only once every process runs the new version, because the previous one ignores them.

Old queue workers may still run for a while after a deployment, because Laravel Cloud [lets running processes complete](https://cloud.laravel.com/docs/deployments). If one of them creates a domain, Laravel Cloud never gets its options, although the domain still shows them. Remove the domain, wait for `DomainRemoved`, and add it again once the old workers have stopped.

### Connect Laravel Cloud

[Create an API token](https://github.com/xavizera/laravel-cloud-domains#connect-laravel-cloud) and add it to your environment:

```ini
LARAVEL_CLOUD_API_TOKEN=""
```

On Laravel Cloud, the package finds the ID of the environment by itself. Set `LARAVEL_CLOUD_ENVIRONMENT_ID` only to use another environment, or if `cloud-domains:status` says that the ID is missing.

Check the connection by running your application's `cloud-domains:status` command. It lists the environment's domains once, which tests the token and the environment ID. It can't test the permission to create, edit or delete domains. It also shows how many domains are in each state, and the problems that you need to fix. It exits with an error if there are any, so that you can monitor it.

### Run the scheduler and a queue

The package checks domains from queued jobs. It also schedules `cloud-domains:sync` every hour, for checks that are more than 15 minutes away and for jobs that were lost. You don't have to schedule it yourself, but the scheduler has to run.

Managed queues need the `sqs` feature of `laravel-rust`. New applications have it in their `Cargo.toml`. If yours doesn't, add it:

```bash
cargo add laravel-rust --features sqs
```

If your environment scales to zero, use a managed queue. The hourly sync wakes a sleeping environment, which then stays awake for its sleep timeout. Queued jobs don't wake it, but a managed queue runs on its own compute. With your own worker in a sleeping environment, checks wait until it wakes, at the latest for the hourly sync.

FIFO queues can't delay a job. If yours is one, set `CLOUD_DOMAINS_QUEUE` to the name of a standard queue. Otherwise, `add_custom_domain` returns an error after it saved the domain.

The web server, the scheduler and your queue workers are separate processes, so use a cache store that they share, such as `database` or `redis`. With the default `memory` store, they repeat each other's checks, and may ignore a call to `verify` for up to five minutes after an earlier one.

## Usage

### Add a domain

```rust
use laravel_cloud_domains::{AddDomainError, HasCustomDomains, HostnameError};
# use laravel::model::model;
# #[model] pub struct Team { pub id: i64 }
# impl HasCustomDomains for Team {}

async fn connect(team: &Team, hostname: &str) -> laravel::Result<String> {
    match team.add_custom_domain(hostname).await {
        Ok(domain) => Ok(format!("{} was added.", domain.hostname)),
        Err(AddDomainError::Hostname(HostnameError::Unavailable)) => Ok("Someone else uses this domain.".to_owned()),
        // The other messages are fit to show to the customer too.
        Err(AddDomainError::Hostname(error)) => Ok(error.to_string()),
        Err(error) => Err(error.into()),
    }
}
```

A `HostnameError` is `Invalid`, `Reserved` or `Unavailable`. The other errors are `AddDomainError::NotConfigured`, if a setting is missing, and `AddDomainError::Other`. If a handler returns a `HostnameError` with `?`, the response is a `422` with its message.

The package doesn't know who may manage a team's domains, so authorize the user first.

Adding domains takes turns. If you add one inside a transaction of your own, keep it short, because other requests that add a domain wait until it ends. On MySQL and MariaDB, jobs that check or remove a domain may wait too, if you add it with `wildcard`.

> [!WARNING]
> Laravel Cloud checks that a domain points to your application, but it can't tell which of your tenants owns it. If you don't trust every tenant, verify who owns a domain yourself before you call `add_custom_domain`.

The first team to add a domain holds it until they remove it. [Read what can go wrong](https://github.com/xavizera/laravel-cloud-domains#know-who-owns-a-domain) if you don't check.

Failed setups keep the hostname until someone removes them. This command removes the domains that need attention, never connected, and haven't changed for 7 days. Use `--days` to choose another number:

```bash
laravel cloud-domains:prune --days=30
```

The package never runs it by itself. To run it every day, schedule it in `src/app.rs`:

```rust,no_run
use laravel::Application;

# let _ =
Application::configure()
    .with_schedule(|schedule, _| {
        schedule.command("cloud-domains:prune").daily();
    })
# ;
```

### Choose how it connects

By default, a customer publishes one A record, and the domain connects after that. Pass `DomainOptions` to `add_custom_domain_with` to change that for a domain:

```rust
use laravel_cloud_domains::{Cloudflare, DomainOptions, WwwRedirect};
# use laravel_cloud_domains::{AddDomainError, HasCustomDomains};

# async fn connect(team: impl HasCustomDomains) -> Result<(), AddDomainError> {
team.add_custom_domain_with(
    "example.com",
    DomainOptions {
        zero_downtime: true,
        cloudflare: Cloudflare::Proxy,
        www_redirect: Some(WwwRedirect::WwwToRoot),
        wildcard: true,
    },
)
.await?;

// Leave out what you don't need.
let options = DomainOptions {
    wildcard: true,
    ..Default::default()
};
team.add_custom_domain_with("example.org", options).await?;
# Ok(()) }
```

| Option | What it does |
| --- | --- |
| `zero_downtime` | Verifies the domain before your customer switches their DNS. Use it for a domain that already serves a live site. [See the steps](#move-a-live-site-without-downtime) |
| `cloudflare` | `Cloudflare::Dns` if the customer's DNS is on Cloudflare, or `Cloudflare::Proxy` if Cloudflare also proxies the domain. The default is `Cloudflare::None` |
| `www_redirect` | Also connects the `www.` name, and redirects `WwwRedirect::WwwToRoot` or `WwwRedirect::RootToWww`. Both names resolve to the same domain |
| `wildcard` | Also connects every subdomain, such as `shop.example.com`. They all resolve to the same domain |

Options can't change later. Remove the domain and add it again instead. Adding a domain that the team already has returns it with the options it has.

With a `www` redirect or a wildcard, the domain becomes active only once every name is verified, so your customer has to publish all the records.

A wildcard belongs to one team. Nobody else can add a hostname below it, and adding it fails with `HostnameError::Unavailable` if another team already has one there. The same team can add `shop.example.com` as its own domain, which then wins over the wildcard. Deeper names, such as `a.shop.example.com`, don't resolve through a wildcard. A wildcard above one of your [reserved hostnames](#configuration), such as the host of `APP_URL`, is refused.

> [!WARNING]
> A tenant can add a wildcard for a name they don't own, even for a shared suffix such as `co.uk`. It won't connect, but nobody else can add a hostname below it until you remove it. If you don't trust every tenant, verify who owns a domain before you add a wildcard for it. You can also add shared suffixes to `reserved`, which doesn't stop anyone from adding `example.co.uk`.

### Show the DNS records

`domain.dns_records()` lists the records that Laravel Cloud asks for, usually one A record. Each has a `kind`, `name` and `value`, and a `purpose`: `ownership`, `certificate` or `origin`. It's empty for a few seconds after you add a domain, while a job creates it there.

Tell your customers to keep the `certificate` records, whose names start with `_acme-challenge`, because Laravel Cloud renews the certificate with them. On Cloudflare, those must be set to "DNS only", even if the domain itself is proxied.

The package checks every minute for the first 15 minutes, then every five minutes. To check sooner, for example from a button:

```rust
# async fn check(mut domain: laravel_cloud_domains::Domain) -> laravel::Result<()> {
domain.verify().await?;
# Ok(()) }
```

### Move a live site without downtime

A domain with `zero_downtime` takes two steps, so tell your customer when to do each:

1. While the domain is `State::PreVerifying`, `dns_records()` has only the records that prove ownership and issue the certificate. The customer publishes those, and their current site keeps running.
2. Once the domain is `State::PreVerified`, `DomainPreVerified` is dispatched and `dns_records()` has the origin records too. The customer switches to those.

```rust
use laravel::event::{Event, listener};
use laravel_cloud_domains::events::DomainPreVerified;

#[listener]
pub async fn ask_for_the_switch(event: Event<DomainPreVerified>) -> laravel::Result<()> {
    for record in event.domain.dns_records().iter().filter(|record| record.purpose == "origin") {
        tracing::info!(name = record.name, value = record.value, "The customer can publish this now");
    }

    Ok(())
}
```

A pre-verified domain already resolves, so your application can serve requests as soon as the customer's DNS changes. It becomes `State::Active` after that. [Laravel Cloud gives up](https://cloud.laravel.com/docs/domains) if the customer takes too long, about 12 hours for the first step and 48 more for the second. The domain then needs attention.

### Follow its progress

| `domain.state` | Meaning |
| --- | --- |
| `State::Provisioning` | Creating the domain on Laravel Cloud |
| `State::PreVerifying` | With `zero_downtime`: waiting for the ownership and certificate records |
| `State::PreVerified` | With `zero_downtime`: ready for the customer to switch their DNS. Resolves already |
| `State::PendingDns` | Waiting for the origin records |
| `State::PendingTls` | Waiting for the certificate |
| `State::Active` | Ready |
| `State::NeedsAttention` | Couldn't be connected, or is gone from Laravel Cloud |
| `State::Removing` | No longer in use, being cleaned up |

`domain.reason` says what went wrong, or is `None`:

| Reason | What to do |
| --- | --- |
| `Reason::SetupFailed` | Laravel Cloud gave up on the domain, or no longer has it. Check the DNS records, then call `verify` to start the setup again |
| `Reason::HostnameUnavailable` | The domain, or a wildcard that covers it, is in use elsewhere. Free it there, then call `verify` |
| `Reason::NotReady` | Laravel Cloud reported that an active domain is no longer fully verified. It keeps resolving, but check its DNS records |

Listen for `DomainPreVerified`, `DomainActivated`, `DomainDeactivated`, `DomainNeedsAttention` and `DomainRemoved` to follow changes:

```rust
use laravel::event::{Event, listener};
use laravel_cloud_domains::events::DomainActivated;

#[listener]
pub async fn announce_domain(event: Event<DomainActivated>) -> laravel::Result<()> {
    tracing::info!(hostname = event.domain.hostname, "The domain is ready");

    Ok(())
}
```

### Know when you have to act

`DomainNeedsOperator` is dispatched when a domain can't continue until you fix something, such as an expired token. Use it to alert yourself, and never show it to customers:

```rust
use laravel::event::{Event, listener};
use laravel_cloud_domains::events::DomainNeedsOperator;

#[listener]
pub async fn alert_operator(event: Event<DomainNeedsOperator>) -> laravel::Result<()> {
    let domain = &event.domain;
    tracing::error!(hostname = domain.hostname, problem = ?domain.operator_error, "A custom domain needs you");

    Ok(())
}
```

There is one event for each affected domain, so an expired token can cause many. The same problem isn't reported again until it's solved or another one replaces it. `cloud-domains:status` explains each problem.

### List a team's domains

```rust
# use laravel_cloud_domains::{Domain, HasCustomDomains};
# async fn list(team: impl HasCustomDomains) -> laravel::Result<()> {
let domains = team
    .custom_domains()
    .order_by(Domain::hostname.asc())
    .get()
    .await?;
# Ok(()) }
```

`custom_domains` returns a model query.

### Find the tenant for a request

```rust
use laravel::prelude::*;
use laravel_cloud_domains::resolve;
# use laravel::model::model;
# use laravel_cloud_domains::HasCustomDomains;
# #[model] pub struct Team { pub id: i64, pub name: String }
# impl HasCustomDomains for Team {}

pub async fn show(request: Request) -> laravel::Result<String> {
    let (domain, team) = resolve::<Team>(&request.host()).await?.or_abort(404)?;

    Ok(format!("{} on {}", team.name, domain.hostname))
}
```

Or use the middleware, which never blocks a request by itself. `CustomDomain` holds `None` if the request's host isn't a customer's domain:

```rust
use laravel::prelude::*;
use laravel::routing::Router;
use laravel_cloud_domains::{CustomDomain, ResolveCustomDomain};
# use laravel::model::model;
# use laravel_cloud_domains::HasCustomDomains;
# #[model] pub struct Team { pub id: i64, pub name: String }
# impl HasCustomDomains for Team {}

pub fn routes(route: &mut Router) {
    route.get("/", home).middleware(ResolveCustomDomain::<Team>::new());
}

pub async fn home(CustomDomain(found): CustomDomain<Team>) -> String {
    match found {
        Some((domain, team)) => format!("{} on {}", team.name, domain.hostname),
        None => "Welcome".to_owned(),
    }
}
```

Only active and pre-verified domains with an existing owner of that model resolve. On Laravel Cloud, Laravel Rust accepts requests for your customers' domains by itself, unless you gave `trust_hosts` a list of your own.

### Remove a domain

```rust
# async fn remove(mut domain: laravel_cloud_domains::Domain) -> laravel::Result<()> {
domain.remove().await?;
# Ok(()) }
```

The domain stops resolving at once, and a job deletes it from Laravel Cloud. Remove a team's domains before you delete the team. Otherwise they stop resolving, but stay on Laravel Cloud.

Don't make a customer's domain the primary domain of your environment. Laravel Cloud [refuses to remove a primary domain](https://cloud.laravel.com/docs/domains#managing-domains) until you unset it, so the package couldn't finish removing it.

## Configuration

Change settings in code in `src/app.rs`:

```rust,no_run
use laravel::Application;
use laravel_cloud_domains::CloudDomainsConfig;

# let _ =
Application::configure()
    .with_config(|config, _| {
        config.section_mut::<CloudDomainsConfig>().reserved =
            vec!["example.com".to_owned(), "*.example.com".to_owned()];
    })
# ;
```

`reserved` lists hostnames your customers may not add. The host of `APP_URL` and every `*.laravel.cloud` host are always reserved. `CLOUD_DOMAINS_QUEUE_CONNECTION` and `CLOUD_DOMAINS_QUEUE` choose where the package's jobs go.

## Testing

`FakeCloud` replaces Laravel Cloud, so your tests need no network or token:

```rust,no_run
use laravel::testing::prelude::*;
use laravel_cloud_domains::HasCustomDomains;
use laravel_cloud_domains::testing::FakeCloud;
# use laravel::model::{create, model};
# #[model] pub struct Team { pub id: i64, pub name: String }
# impl HasCustomDomains for Team {}
# mod app { pub mod testing { pub fn create() -> laravel::Application { unimplemented!() } } }

#[laravel::test]
async fn customers_reach_their_team(app: Application) -> laravel::Result<()> {
    let cloud = FakeCloud::new(&app);
    let team = create!(Team { name: "Acme" }).await?;

    let mut domain = team.add_custom_domain("portal.example.com").await?;
    cloud.activate(&mut domain).await;

    app.get("https://portal.example.com/").await.assert_ok();

    Ok(())
}
```

Use `provision`, `pre_verify`, `activate`, `fail` and `finish_removal` to move a domain along.

## Limitations

The [limitations of the PHP package](https://github.com/xavizera/laravel-cloud-domains#limitations) apply here too.

## License

[MIT](https://github.com/xavizera/laravel-cloud-domains/blob/main/rust/LICENSE)
