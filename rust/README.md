# Laravel Cloud Domains for Laravel Rust

Let your customers connect their own domains to your multi-tenant [Laravel Rust](https://laravel.com/rust) application on [Laravel Cloud](https://cloud.laravel.com).

```rust,ignore
let domain = team.add_custom_domain("portal.example.com").await?;

domain.dns_records(); // What your customer has to publish, once a job has created the domain
```

> [!NOTE]
> This is an early, community-maintained package. It isn't an official Laravel product, and its API may change before version 1.0.

## Requirements

- Rust 1.99 and Laravel Rust 0.5
- An application on Laravel Cloud, with the scheduler running, and a queue worker or a [managed queue](https://laravel.com/cloud/docs/queues)
- MySQL, MariaDB, PostgreSQL or SQLite

## Installation

```bash
cargo add laravel-cloud-domains --git https://github.com/xavizera/laravel-cloud-domains --tag rust/v0.1.0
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

Then run `migrate`, which creates the `cloud_domains` table.

[Create an API token](https://github.com/xavizera/laravel-cloud-domains#connect-laravel-cloud) and set it along with the ID of the environment that serves your customers:

```ini
LARAVEL_CLOUD_API_TOKEN=""
LARAVEL_CLOUD_ENVIRONMENT_ID=
```

The `cloud-domains:status` command shows the problems that you need to fix, such as an expired token, and exits with an error so that you can monitor it.

## Usage

### Add a domain

```rust
use laravel_cloud_domains::{Domain, HasCustomDomains, HostnameError};
# use laravel::model::model;
# #[model] pub struct Team { pub id: i64 }
# impl HasCustomDomains for Team {}

async fn connect(team: &Team, hostname: &str) -> laravel::Result<Result<Domain, HostnameError>> {
    match team.add_custom_domain(hostname).await {
        Ok(domain) => Ok(Ok(domain)),
        Err(error) => match error.downcast_ref::<HostnameError>() {
            // Its message is fit to show to the customer.
            Some(problem) => Ok(Err(*problem)),
            None => Err(error),
        },
    }
}
```

A `HostnameError` is `Invalid`, `Reserved` or `Unavailable`. If a handler returns it with `?`, the response is a `422`.

The package doesn't know who may manage a team's domains, so authorize the user first.

> [!WARNING]
> Laravel Cloud checks that a domain points to your application, but it can't tell which of your tenants owns it. If you don't trust every tenant, verify who owns a domain yourself before you call `add_custom_domain`.

The first team to add a domain holds it until they remove it. [Read what can go wrong](https://github.com/xavizera/laravel-cloud-domains#know-who-owns-a-domain) if you don't check.

### Show the DNS records

`domain.dns_records()` lists the records that Laravel Cloud asks for, usually one A record. Each has a `kind`, `name` and `value`. It's empty for a few seconds after you add a domain, while a job creates it there.

The package checks every minute for the first 15 minutes, then every five minutes. To check sooner, for example from a button:

```rust
# async fn check(mut domain: laravel_cloud_domains::Domain) -> laravel::Result<()> {
domain.verify().await?;
# Ok(()) }
```

### Follow its progress

| `domain.state` | Meaning |
| --- | --- |
| `State::Provisioning` | Creating the domain on Laravel Cloud |
| `State::PendingDns` | Waiting for the A record |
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

Listen for `DomainActivated`, `DomainDeactivated`, `DomainNeedsAttention` and `DomainRemoved` to follow changes:

```rust
use laravel::event::{Event, listener};
use laravel_cloud_domains::events::DomainActivated;

#[listener]
pub async fn announce_domain(event: Event<DomainActivated>) -> laravel::Result<()> {
    tracing::info!(hostname = event.domain.hostname, "The domain is ready");

    Ok(())
}
```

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

Only active domains with an existing owner of that model resolve. On Laravel Cloud, Laravel Rust accepts requests for your customers' domains by itself, unless you gave `trust_hosts` a list of your own.

### Remove a domain

```rust
# async fn remove(mut domain: laravel_cloud_domains::Domain) -> laravel::Result<()> {
domain.remove().await?;
# Ok(()) }
```

The domain stops resolving at once, and a job deletes it from Laravel Cloud. Remove a team's domains before you delete the team. Otherwise they stop resolving, but stay on Laravel Cloud.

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

If several processes share the work, use a shared cache store such as `database` or `redis`, so that they don't repeat each other's checks.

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

Use `provision`, `activate`, `fail` and `finish_removal` to move a domain along.

## Limitations

The [limitations of the PHP package](https://github.com/xavizera/laravel-cloud-domains#limitations) apply here too.

## License

[MIT](https://github.com/xavizera/laravel-cloud-domains/blob/main/rust/LICENSE)
