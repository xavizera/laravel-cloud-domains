use laravel::container::Inject;
use laravel::queue::{Queueable, job};
use laravel::str::Uuid;
use laravel::time::Timestamp;

use crate::Domain;
use crate::lifecycle::CloudDomains;

// Uniqueness only avoids repeated work here. The lifecycle keeps concurrent jobs correct without
// it, and the next wake or sync picks up any job that is lost.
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

/// Queues the checks that are due at the start of a minute.
#[derive(Queueable)]
pub(crate) struct WakeDomains {
    /// The minute, counted from the Unix epoch.
    minute: i64,
}

impl WakeDomains {
    pub(crate) fn at(time: Timestamp) -> Self {
        Self {
            minute: time.as_second().div_euclid(60),
        }
    }
}

// The lock outlasts the longest delay and every try together. The job holds it until it finishes, so
// a connection that ignores delays can't run a wake inside itself.
#[job(
    name = "cloud-domains.wake",
    tries = 3,
    backoff = 10.seconds(),
    timeout = 80.seconds(),
    unique_for = 20.minutes()
)]
impl WakeDomains {
    fn unique_id(&self) -> i64 {
        self.minute
    }

    async fn handle(self, domains: Inject<CloudDomains>) -> laravel::Result<()> {
        domains.wake().await
    }
}
