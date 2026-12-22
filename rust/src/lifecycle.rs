//! The lifecycle follows shared/specifications/lifecycle.md.
//!
//! Network requests never run inside a transaction. Every write goes through `update` or `drop`,
//! which lock the row and stop if another worker, or a removal, changed it since it was read.

use std::time::Duration;

use laravel::config::Config;
use laravel::container::Inject;
use laravel::db::{self, Builder, Json};
use laravel::http::client::reqwest::Url;
use laravel::model::{FoundOrCreated, create};
use laravel::queue::{self, Job};
use laravel::time::Timestamp;

use crate::cloud::{Action, Client, Cloud, CloudDomain, Outcome};
use crate::domain::DomainUpdate;
use crate::events::{DomainActivated, DomainDeactivated, DomainNeedsAttention, DomainRemoved};
use crate::jobs::{PollDomains, ProcessDomain, RefreshDomain};
use crate::{CloudDomainsConfig, Domain, HostnameError, NotConfigured, OperatorError, Reason, State, hostname};

const MINUTE: Duration = Duration::from_mins(1);
const PENDING_INTERVAL: Duration = Duration::from_mins(5);
const FAST_WINDOW: Duration = Duration::from_mins(15);
const ACTIVE_INTERVAL: Duration = Duration::from_hours(24);
const OPERATOR_INTERVAL: Duration = Duration::from_hours(1);
const REFUSED_INTERVAL: Duration = MINUTE;
const REFUSED_LIMIT: Duration = Duration::from_mins(5);
const IDEMPOTENCY_WINDOW: Duration = Duration::from_hours(24);

/// The states that wait for this package.
const PROCESSED: [State; 2] = [State::Provisioning, State::Removing];
/// The states that wait for Laravel Cloud.
const POLLED: [State; 3] = [State::PendingDns, State::PendingTls, State::Active];

/// The package's service.
pub(crate) struct CloudDomains {
    pub(crate) config: CloudDomainsConfig,
    reserved: Vec<String>,
    pub(crate) cloud: Cloud,
}

/// The event to dispatch once a change commits.
#[derive(Clone, Copy)]
enum Announce {
    Nothing,
    Activated,
    Deactivated,
    NeedsAttention,
    /// An active domain is gone from Laravel Cloud, which is both of the above.
    Gone,
}

impl Announce {
    async fn dispatch(self, domain: &Domain) -> laravel::Result<()> {
        let domain = domain.clone();

        match self {
            Self::Nothing => Ok(()),
            Self::Activated => DomainActivated { domain }.dispatch().await,
            Self::Deactivated => DomainDeactivated { domain }.dispatch().await,
            Self::NeedsAttention => DomainNeedsAttention { domain }.dispatch().await,
            Self::Gone => {
                DomainDeactivated { domain: domain.clone() }.dispatch().await?;
                DomainNeedsAttention { domain }.dispatch().await
            }
        }
    }
}

impl CloudDomains {
    pub(crate) fn new(config: &Config) -> Self {
        let settings = config.section::<CloudDomainsConfig>().clone();
        let cloud = Cloud::Live(Client::new(&settings.token));

        Self::with(settings, &config.app.url, cloud)
    }

    pub(crate) fn with(config: CloudDomainsConfig, app_url: &str, cloud: Cloud) -> Self {
        let mut reserved = vec!["*.laravel.cloud".to_owned()];
        reserved.extend(config.reserved.iter().cloned());
        reserved.extend(
            Url::parse(app_url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned)),
        );

        Self {
            config,
            reserved,
            cloud,
        }
    }

    /// Returns the service of the current application.
    pub(crate) async fn resolve() -> laravel::Result<Inject<Self>> {
        laravel::resolve().await
    }

    pub(crate) async fn add(&self, owner_type: &str, owner_id: &str, hostname: &str) -> laravel::Result<Domain> {
        let hostname = hostname::parse(hostname, &self.reserved)?;
        self.configured()?;

        // Parallel requests for one hostname can deadlock on its unique index.
        let domain = db::transaction_with_attempts(3, async |_| {
            Domain::first_or_create(
                Domain::hostname.eq(hostname.as_str()),
                create!(Domain {
                    owner_type,
                    owner_id,
                    state: State::Provisioning,
                    environment_id: self.config.environment.as_str(),
                    attempt: 1,
                    next_check_at: now(),
                    ..
                }),
            )
            .found_or_created()
            .await
        })
        .await?;

        match domain {
            FoundOrCreated::Created(domain) => {
                self.dispatch(ProcessDomain { domain_id: domain.id }).await?;

                Ok(domain)
            }
            FoundOrCreated::Found(domain) => {
                let same_owner = domain.owner_type == owner_type && domain.owner_id == owner_id;
                if !same_owner || domain.state == State::Removing {
                    return Err(HostnameError::Unavailable.into());
                }

                Ok(domain)
            }
        }
    }

    /// Queues the checks that are due.
    pub(crate) async fn sync(&self) -> laravel::Result<()> {
        self.configured()?;

        for domain in due(&PROCESSED).order_by(Domain::next_check_at.asc()).get().await? {
            self.dispatch(ProcessDomain { domain_id: domain.id }).await?;
        }
        if due(&POLLED).exists().await? {
            self.dispatch(PollDomains {}).await?;
        }

        Ok(())
    }

    pub(crate) async fn request_check(&self, domain: &mut Domain) -> laravel::Result<()> {
        domain.refresh().await?;
        if domain.state.is_pending() {
            return self.dispatch(RefreshDomain { domain_id: domain.id }).await;
        }

        let restart = domain.state == State::NeedsAttention;
        let updated = self
            .update(domain, Announce::Nothing, |row| {
                let row = row.next_check_at(now());

                if restart {
                    row.state(State::Provisioning).reason(None::<Reason>)
                } else {
                    row
                }
            })
            .await?;
        if !updated {
            return Ok(());
        }
        if domain.is_active() {
            return self.dispatch(PollDomains {}).await;
        }

        self.dispatch(ProcessDomain { domain_id: domain.id }).await
    }

    /// Unlike the other steps, a removal applies whatever changed since the domain was read.
    pub(crate) async fn request_removal(&self, domain: &mut Domain) -> laravel::Result<()> {
        let id = domain.id;
        let removing = db::transaction_with_attempts(3, async |_| {
            let Some(mut current) = Domain::query().lock_for_update().find(id).await? else {
                return Ok(None);
            };
            let announce = if current.is_active() {
                Announce::Deactivated
            } else {
                Announce::Nothing
            };
            current
                .update()
                .state(State::Removing)
                .reason(None::<Reason>)
                .next_check_at(now())
                .await?;
            announce.dispatch(&current).await?;

            Ok(Some(current))
        })
        .await?;

        let Some(removing) = removing else {
            return Ok(());
        };
        *domain = removing;

        self.dispatch(ProcessDomain { domain_id: id }).await
    }

    /// Takes the next step of a domain that is waiting for this package.
    pub(crate) async fn process(&self, domain: &mut Domain) -> laravel::Result<()> {
        self.configured()?;

        match domain.state {
            State::Provisioning => self.provision(domain).await,
            State::Removing => self.clean_up(domain).await,
            _ => Ok(()),
        }
    }

    /// Asks Laravel Cloud to check a domain now, because the customer asked.
    pub(crate) async fn refresh(&self, domain: &mut Domain) -> laravel::Result<()> {
        self.configured()?;

        let Some(cloud_id) = domain.cloud_id.clone().filter(|_| domain.state.is_pending()) else {
            return Ok(());
        };
        if self.environment_changed(domain).await? {
            return Ok(());
        }

        let outcome = self.cloud.verify(&cloud_id).await;
        if let Some(found) = outcome.domain() {
            return self.apply(domain, found).await;
        }
        if outcome.action == Action::Operator {
            return self.stop(domain, operator_error(&outcome)).await;
        }

        Ok(())
    }

    /// Reads the status of every domain that is due, with as few requests as possible.
    pub(crate) async fn poll(&self) -> laravel::Result<()> {
        self.configured()?;

        let mut domains = Vec::new();
        for mut domain in due(&POLLED).filter(Domain::cloud_id.is_not_null()).get().await? {
            if !self.environment_changed(&mut domain).await? {
                domains.push(domain);
            }
        }
        if domains.is_empty() {
            return Ok(());
        }

        let list = self.cloud.list(&self.config.environment).await;
        for domain in &mut domains {
            let Some(cloud_id) = domain.cloud_id.clone() else {
                continue;
            };

            if list.action != Action::Ok {
                self.postpone(domain, &list).await?;
            } else if let Some(found) = list.find_by_id(&cloud_id) {
                self.apply(domain, found).await?;
            } else {
                self.confirm_missing(domain, &cloud_id).await?;
            }
        }

        Ok(())
    }

    async fn provision(&self, domain: &mut Domain) -> laravel::Result<()> {
        if self.environment_changed(domain).await? {
            return Ok(());
        }

        let next_attempt = domain.attempt + 1;
        if let Some(cloud_id) = domain.cloud_id.clone() {
            // A Cloud domain that is still here failed, and is replaced by a new one.
            let replaced = self.delete_from_cloud(domain, &cloud_id).await?
                && self
                    .update(domain, Announce::Nothing, |row| {
                        row.cloud_id(None::<String>)
                            .attempt(next_attempt)
                            .create_sent_at(None::<Timestamp>)
                            .records(None::<Json<_>>)
                            .hostname_status(None::<String>)
                            .ssl_status(None::<String>)
                            .origin_status(None::<String>)
                    })
                    .await?;
            if !replaced {
                return Ok(());
            }
        } else if create_is_too_old_to_repeat(domain) {
            let restarted = self.nothing_was_created(domain).await?
                && self
                    .update(domain, Announce::Nothing, |row| {
                        row.attempt(next_attempt).create_sent_at(None::<Timestamp>)
                    })
                    .await?;
            if !restarted {
                return Ok(());
            }
        }

        let Some(outcome) = self.create(domain).await? else {
            return Ok(());
        };
        if let Some(created) = outcome.domain() {
            let updated = self
                .update(domain, Announce::Nothing, |row| {
                    row.state(State::PendingDns)
                        .cloud_id(created.id.as_str())
                        .records(Json(created.records.clone().unwrap_or_default()))
                        .create_refused_at(None::<Timestamp>)
                        .operator_error(None::<OperatorError>)
                        .next_check_at(now())
                })
                .await?;

            return if updated {
                self.dispatch(PollDomains {}).await
            } else {
                Ok(())
            };
        }
        if outcome.action == Action::RetryLimited {
            return self.hostname_refused(domain).await;
        }

        self.postpone(domain, &outcome).await
    }

    async fn hostname_refused(&self, domain: &mut Domain) -> laravel::Result<()> {
        let now = now();
        let since = domain.create_refused_at.unwrap_or(now);

        if since + REFUSED_LIMIT > now {
            self.update(domain, Announce::Nothing, |row| {
                row.create_refused_at(since)
                    .operator_error(None::<OperatorError>)
                    .next_check_at(now + REFUSED_INTERVAL)
            })
            .await?;
        } else {
            self.update(domain, Announce::NeedsAttention, |row| {
                row.state(State::NeedsAttention)
                    .reason(Reason::HostnameUnavailable)
                    .create_refused_at(None::<Timestamp>)
                    .operator_error(None::<OperatorError>)
                    .next_check_at(None::<Timestamp>)
            })
            .await?;
        }

        Ok(())
    }

    async fn clean_up(&self, domain: &mut Domain) -> laravel::Result<()> {
        if domain.cloud_id.is_none() && domain.create_sent_at.is_none() {
            return self.drop(domain).await;
        }
        if self.environment_changed(domain).await? {
            return Ok(());
        }

        let cloud_id = if let Some(cloud_id) = domain.cloud_id.clone() {
            cloud_id
        } else {
            if create_is_too_old_to_repeat(domain) {
                return if self.nothing_was_created(domain).await? {
                    self.drop(domain).await
                } else {
                    Ok(())
                };
            }

            // Repeating the create with the same key tells us which domain it made, if any.
            let Some(outcome) = self.create(domain).await? else {
                return Ok(());
            };
            if outcome.action == Action::RetryLimited {
                return self.drop(domain).await;
            }
            let Some(created) = outcome.domain() else {
                return self.postpone(domain, &outcome).await;
            };
            let updated = self
                .update(domain, Announce::Nothing, |row| row.cloud_id(created.id.as_str()))
                .await?;
            if !updated {
                return Ok(());
            }

            created.id.clone()
        };

        if self.delete_from_cloud(domain, &cloud_id).await? {
            self.drop(domain).await?;
        }

        Ok(())
    }

    /// Sends the create request of the domain's current attempt. Returns `None` if the domain
    /// changed meanwhile.
    async fn create(&self, domain: &mut Domain) -> laravel::Result<Option<Outcome>> {
        let sent_before = domain.create_sent_at;

        // Record the request before sending it, so a crash can't hide a domain that it created.
        if sent_before.is_none()
            && !self
                .update(domain, Announce::Nothing, |row| row.create_sent_at(now()))
                .await?
        {
            return Ok(None);
        }

        let key = format!("{}-{}", domain.id, domain.attempt);
        let outcome = self.cloud.create(&domain.environment_id, &domain.hostname, &key).await;

        // Laravel Cloud answers these when the request created nothing.
        let sent_at = match outcome.action {
            Action::Find => {
                let list = self.cloud.list(&domain.environment_id).await;
                if list.action != Action::Ok {
                    return Ok(Some(list));
                }

                return Ok(Some(match list.find_by_name(&domain.hostname) {
                    Some(found) => Outcome::found(vec![found.clone()]),
                    None => Outcome::new(Action::Retry),
                }));
            }
            Action::Operator => sent_before,
            Action::RetryLimited => None,
            _ => return Ok(Some(outcome)),
        };
        let updated = self
            .update(domain, Announce::Nothing, |row| row.create_sent_at(sent_at))
            .await?;

        Ok(updated.then_some(outcome))
    }

    /// Whether an old create request with an unknown result made nothing.
    async fn nothing_was_created(&self, domain: &mut Domain) -> laravel::Result<bool> {
        let list = self.cloud.list(&domain.environment_id).await;
        if list.action != Action::Ok {
            self.postpone(domain, &list).await?;

            return Ok(false);
        }
        if list.find_by_name(&domain.hostname).is_none() {
            return Ok(true);
        }
        self.stop(domain, OperatorError::CreateUnconfirmed).await?;

        Ok(false)
    }

    /// Deletes the domain that this claim created, and returns whether it's confirmed gone.
    async fn delete_from_cloud(&self, domain: &mut Domain, cloud_id: &str) -> laravel::Result<bool> {
        let mut outcome = self.cloud.delete(cloud_id).await;

        if outcome.action == Action::ConfirmMissing {
            outcome = self.cloud.list(&domain.environment_id).await;
            if outcome.action == Action::Ok && outcome.find_by_id(cloud_id).is_some() {
                outcome = Outcome::new(Action::Retry);
            }
        }
        if outcome.action == Action::Ok {
            return Ok(true);
        }
        self.postpone(domain, &outcome).await?;

        Ok(false)
    }

    /// Gets a domain that is missing from the list, because pages can shift between requests.
    async fn confirm_missing(&self, domain: &mut Domain, cloud_id: &str) -> laravel::Result<()> {
        let outcome = self.cloud.get(cloud_id).await;
        if let Some(found) = outcome.domain() {
            return self.apply(domain, found).await;
        }
        if outcome.action == Action::ConfirmMissing {
            return self.mark_as_gone(domain).await;
        }

        self.postpone(domain, &outcome).await
    }

    /// Records that Laravel Cloud confirmed that a domain is gone, so it has no statuses.
    async fn mark_as_gone(&self, domain: &mut Domain) -> laravel::Result<()> {
        let announce = if domain.is_active() {
            Announce::Gone
        } else {
            Announce::NeedsAttention
        };

        self.update(domain, announce, |row| {
            row.state(State::NeedsAttention)
                .reason(Some(Reason::SetupFailed))
                .hostname_status(None::<String>)
                .ssl_status(None::<String>)
                .origin_status(None::<String>)
                .operator_error(None::<OperatorError>)
                .checked_at(now())
                .next_check_at(None::<Timestamp>)
        })
        .await?;

        Ok(())
    }

    /// Records what Laravel Cloud says about a domain.
    async fn apply(&self, domain: &mut Domain, found: &CloudDomain) -> laravel::Result<()> {
        let now = now();
        let (state, reason) = state_for(
            found.hostname_status.as_deref(),
            found.ssl_status.as_deref(),
            found.origin_status.as_deref(),
        );

        let (state, reason, activated_at, next_check_at, announce) = if domain.is_active() {
            // Losing readiness doesn't change who holds the hostname, so an active domain keeps
            // resolving.
            let reason = (state != State::Active).then_some(Reason::NotReady);
            let announce = if reason.is_some() && domain.reason.is_none() {
                Announce::NeedsAttention
            } else {
                Announce::Nothing
            };

            (
                State::Active,
                reason,
                domain.activated_at,
                Some(now + ACTIVE_INTERVAL),
                announce,
            )
        } else {
            let (activated_at, next_check_at, announce) = match state {
                State::Active => (Some(now), Some(now + ACTIVE_INTERVAL), Announce::Activated),
                State::NeedsAttention => (domain.activated_at, None, Announce::NeedsAttention),
                _ => (
                    domain.activated_at,
                    Some(next_pending_check(domain, now)),
                    Announce::Nothing,
                ),
            };

            (state, reason, activated_at, next_check_at, announce)
        };

        self.write(domain, announce, domain.is_active(), |row| {
            let row = row
                .state(state)
                .reason(reason)
                .hostname_status(found.hostname_status.clone())
                .ssl_status(found.ssl_status.clone())
                .origin_status(found.origin_status.clone())
                .operator_error(None::<OperatorError>)
                .activated_at(activated_at)
                .checked_at(now)
                .next_check_at(next_check_at);

            match &found.records {
                Some(records) => row.records(Json(records.clone())),
                None => row,
            }
        })
        .await?;

        Ok(())
    }

    async fn postpone(&self, domain: &mut Domain, outcome: &Outcome) -> laravel::Result<()> {
        match outcome.action {
            Action::PaginationLimit => return self.stop(domain, OperatorError::PaginationLimitExceeded).await,
            Action::Operator => return self.stop(domain, operator_error(outcome)).await,
            _ => {}
        }

        let wait = PENDING_INTERVAL.max(outcome.retry_after.unwrap_or_default());
        self.update(domain, Announce::Nothing, |row| row.next_check_at(now() + wait))
            .await?;

        Ok(())
    }

    async fn stop(&self, domain: &mut Domain, problem: OperatorError) -> laravel::Result<()> {
        self.update(domain, Announce::Nothing, |row| {
            row.operator_error(problem).next_check_at(now() + OPERATOR_INTERVAL)
        })
        .await?;

        Ok(())
    }

    async fn environment_changed(&self, domain: &mut Domain) -> laravel::Result<bool> {
        if domain.environment_id == self.config.environment {
            return Ok(false);
        }
        self.stop(domain, OperatorError::EnvironmentMismatch).await?;

        Ok(true)
    }

    /// Changes a domain, unless it changed since it was read. Returns whether it did.
    async fn update<F>(&self, domain: &mut Domain, announce: Announce, change: F) -> laravel::Result<bool>
    where
        F: Fn(DomainUpdate<'_>) -> DomainUpdate<'_> + Send + Sync,
    {
        self.write(domain, announce, false, change).await
    }

    async fn write<F>(
        &self,
        domain: &mut Domain,
        announce: Announce,
        check_readiness: bool,
        change: F,
    ) -> laravel::Result<bool>
    where
        F: Fn(DomainUpdate<'_>) -> DomainUpdate<'_> + Send + Sync,
    {
        let read = &*domain;
        let change = &change;
        let updated = db::transaction_with_attempts(3, async |_| {
            let Some(mut current) = lock_unchanged(read).await? else {
                return Ok(None);
            };
            if check_readiness && current.reason != read.reason {
                return Ok(None);
            }
            change(current.update()).await?;
            announce.dispatch(&current).await?;

            Ok(Some(current))
        })
        .await?;

        let Some(updated) = updated else {
            return Ok(false);
        };
        *domain = updated;

        Ok(true)
    }

    /// Forgets a domain, unless it changed since it was read.
    async fn drop(&self, domain: &Domain) -> laravel::Result<()> {
        db::transaction_with_attempts(3, async |_| {
            let Some(current) = lock_unchanged(domain).await? else {
                return Ok(());
            };
            let removed = DomainRemoved {
                id: current.id,
                hostname: current.hostname.clone(),
                owner_type: current.owner_type.clone(),
                owner_id: current.owner_id.clone(),
            };
            current.delete().await?;

            removed.dispatch().await
        })
        .await
    }

    async fn dispatch<J: Job>(&self, job: J) -> laravel::Result<()> {
        let mut pending = queue::dispatch(job);
        if let Some(connection) = &self.config.queue_connection {
            pending = pending.on_connection(connection);
        }
        if let Some(queue) = &self.config.queue {
            pending = pending.on_queue(queue);
        }
        pending.await?;

        Ok(())
    }

    fn configured(&self) -> Result<(), NotConfigured> {
        if self.config.token.trim().is_empty() || self.config.environment.trim().is_empty() {
            return Err(NotConfigured);
        }

        Ok(())
    }
}

/// Locks a domain for the current transaction, unless it changed since it was read.
async fn lock_unchanged(domain: &Domain) -> laravel::Result<Option<Domain>> {
    let current = Domain::query().lock_for_update().find(domain.id).await?;

    Ok(current.filter(|current| current.state == domain.state && current.attempt == domain.attempt))
}

fn due(states: &[State]) -> Builder<Domain> {
    Domain::query()
        .filter(Domain::state.is_in(states.iter().copied()))
        .filter(Domain::next_check_at.le(now()))
}

fn now() -> Timestamp {
    laravel::now().timestamp()
}

fn create_is_too_old_to_repeat(domain: &Domain) -> bool {
    domain
        .create_sent_at
        .is_some_and(|sent_at| sent_at + IDEMPOTENCY_WINDOW <= now())
}

/// Checks a new setup at every sync, because most customers publish their records right away.
fn next_pending_check(domain: &Domain, now: Timestamp) -> Timestamp {
    if domain.create_sent_at.is_some_and(|sent_at| sent_at + FAST_WINDOW > now) {
        // The sync runs at the start of a minute, so a full minute from now would miss the next one.
        let into_minute = Duration::from_nanos(now.as_nanosecond().rem_euclid(MINUTE.as_nanos() as i128) as u64);

        return now + (MINUTE - into_minute);
    }

    now + PENDING_INTERVAL
}

/// Decides the state that a set of provider statuses leads to. Values we don't know never activate
/// a domain.
pub(crate) fn state_for(hostname: Option<&str>, ssl: Option<&str>, origin: Option<&str>) -> (State, Option<Reason>) {
    let verified = Some("verified");

    if [hostname, ssl, origin].iter().all(|status| *status == verified) {
        (State::Active, None)
    } else if [hostname, ssl, origin]
        .iter()
        .any(|status| matches!(status, Some("failed" | "disabled")))
    {
        (State::NeedsAttention, Some(Reason::SetupFailed))
    } else if hostname == verified && origin == verified {
        (State::PendingTls, None)
    } else {
        (State::PendingDns, None)
    }
}

const fn operator_error(outcome: &Outcome) -> OperatorError {
    match outcome.status {
        Some(401 | 403) => OperatorError::Unauthorized,
        Some(404) => OperatorError::EnvironmentUnavailable,
        _ => OperatorError::RequestRejected,
    }
}
