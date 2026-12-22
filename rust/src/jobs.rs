use laravel::container::Inject;
use laravel::queue::{Queueable, job};
use laravel::str::Uuid;

use crate::Domain;
use crate::lifecycle::CloudDomains;

// Uniqueness only avoids repeated work here. The lifecycle keeps concurrent jobs correct without
// it, and the next sync picks up any job that is lost.
//
// The timeout is below the 90 seconds after which queues hand a job to another worker.

/// Takes the next step of a domain that waits for this package.
#[derive(Queueable)]
pub(crate) struct ProcessDomain {
    pub(crate) domain_id: Uuid,
}

#[job(
    name = "cloud-domains.process",
    tries = 3,
    backoff = 10.seconds(),
    timeout = 80.seconds(),
    unique_for = 5.minutes()
)]
impl ProcessDomain {
    fn unique_id(&self) -> String {
        self.domain_id.to_string()
    }

    async fn handle(self, domains: Inject<CloudDomains>) -> laravel::Result<()> {
        match Domain::find(self.domain_id).await? {
            Some(mut domain) => domains.process(&mut domain).await,
            None => Ok(()),
        }
    }
}

/// Asks Laravel Cloud to check a domain now.
#[derive(Queueable)]
pub(crate) struct RefreshDomain {
    pub(crate) domain_id: Uuid,
}

#[job(
    name = "cloud-domains.refresh",
    tries = 3,
    backoff = 10.seconds(),
    timeout = 80.seconds(),
    unique_for = 5.minutes()
)]
impl RefreshDomain {
    fn unique_id(&self) -> String {
        self.domain_id.to_string()
    }

    async fn handle(self, domains: Inject<CloudDomains>) -> laravel::Result<()> {
        match Domain::find(self.domain_id).await? {
            Some(mut domain) => domains.refresh(&mut domain).await,
            None => Ok(()),
        }
    }
}

/// Reads the status of every domain that is due.
#[derive(Queueable)]
pub(crate) struct PollDomains {}

#[job(
    name = "cloud-domains.poll",
    tries = 3,
    backoff = 10.seconds(),
    timeout = 80.seconds(),
    unique_for = 5.minutes()
)]
impl PollDomains {
    async fn handle(self, domains: Inject<CloudDomains>) -> laravel::Result<()> {
        domains.poll().await
    }
}
