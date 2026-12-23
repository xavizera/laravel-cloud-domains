//! A fake Laravel Cloud, so your tests can move domains through their real lifecycle without the
//! network or a queue worker.

use std::sync::Arc;

use laravel::Application;

use crate::cloud::{Cloud, Memory};
use crate::lifecycle::CloudDomains;
use crate::{CloudDomainsConfig, Domain, State};

/// Laravel Cloud, in memory. Its methods update the domain that you pass them, and panic on an
/// error.
///
/// ```no_run
/// # use laravel::testing::prelude::*;
/// # use laravel_cloud_domains::{Domain, testing::FakeCloud};
/// # async fn test(app: Application, mut domain: Domain) {
/// let cloud = FakeCloud::new(&app);
///
/// cloud.activate(&mut domain).await;
/// # }
/// ```
pub struct FakeCloud {
    domains: Arc<CloudDomains>,
}

impl FakeCloud {
    /// Replaces Laravel Cloud in an application. It also sets the API token and environment ID if
    /// your settings leave them out.
    #[must_use]
    pub fn new(app: &Application) -> Self {
        let mut config = app.config().section::<CloudDomainsConfig>().clone();
        for setting in [&mut config.token, &mut config.environment] {
            if setting.trim().is_empty() {
                "fake".clone_into(setting);
            }
        }
        let cloud = Cloud::Fake(Memory::default());

        Self {
            domains: app.swap(CloudDomains::with(config, &app.config().app.url, cloud)),
        }
    }

    /// Creates the domain on the fake Laravel Cloud, so it has DNS records.
    pub async fn provision(&self, domain: &mut Domain) {
        check(domain.refresh().await);

        if domain.state == State::Provisioning {
            check(self.domains.process(domain).await);
            check(domain.refresh().await);
        }
    }

    /// Verifies a zero downtime domain before the customer switches their DNS, creating it first if
    /// needed. Panics if the domain doesn't have that option.
    pub async fn pre_verify(&self, domain: &mut Domain) {
        assert!(
            domain.zero_downtime,
            "only a zero downtime domain can be pre-verified, and {} isn't one",
            domain.hostname
        );

        self.report(domain, ["verified", "verified", "pending"]).await;
    }

    /// Connects the domain, creating it first if needed.
    pub async fn activate(&self, domain: &mut Domain) {
        self.report(domain, ["verified"; 3]).await;
    }

    /// Makes Laravel Cloud give up on the domain.
    pub async fn fail(&self, domain: &mut Domain) {
        self.report(domain, ["failed"; 3]).await;
    }

    /// Finishes the removal of a domain.
    pub async fn finish_removal(&self, domain: &Domain) {
        if let Some(mut current) = check(Domain::find(domain.id).await)
            && current.state == State::Removing
        {
            check(self.domains.process(&mut current).await);
        }
    }

    async fn report(&self, domain: &mut Domain, statuses: [&str; 3]) {
        self.provision(domain).await;

        let (Some(cloud_id), Cloud::Fake(memory)) = (&domain.cloud_id, &self.domains.cloud) else {
            return;
        };
        memory.report(cloud_id, &domain.hostname, domain.options(), statuses);

        if domain.next_check_at.is_some() {
            check(domain.update().next_check_at(laravel::now()).await);
        }
        check(self.domains.poll().await);
        check(domain.refresh().await);
    }
}

#[track_caller]
fn check<T>(result: laravel::Result<T>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => panic!("the fake Laravel Cloud couldn't change the domain: {error:?}"),
    }
}
