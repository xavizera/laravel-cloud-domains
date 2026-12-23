#![doc = include_str!("../README.md")]

mod cloud;
mod commands;
mod config;
mod domain;
mod error;
pub mod events;
mod hostname;
mod jobs;
mod lifecycle;
mod middleware;
mod owner;
pub mod testing;

#[cfg(test)]
mod tests;

use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

pub use config::CloudDomainsConfig;
pub use domain::{Cloudflare, DnsRecord, Domain, DomainOptions, OperatorError, Reason, State, WwwRedirect};
pub use error::{AddDomainError, HostnameError, NotConfigured};
pub use middleware::{CustomDomain, ResolveCustomDomain};
pub use owner::{HasCustomDomains, resolve};

use lifecycle::CloudDomains;

laravel::db::migrations!(fn migrations = "database/migrations");

/// Installs the package. Add it in `with_providers`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CloudDomainsServiceProvider;

impl ServiceProvider for CloudDomainsServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        let domains = CloudDomains::new(app.config());
        app.instance(domains);
        app.discover(env!("CARGO_CRATE_NAME"));
        app.migrations().add(migrations());
        app.schedule().command("cloud-domains:sync").hourly();
    }
}
