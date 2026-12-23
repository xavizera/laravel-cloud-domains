use laravel::Enum;
use laravel::db::Json;
use laravel::model::model;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::HasCustomDomains;
use crate::hostname::with_www;
use crate::lifecycle::CloudDomains;

/// Where a domain is in its lifecycle. Only an active or pre-verified domain resolves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The domain is being created on Laravel Cloud.
    Provisioning,
    /// Zero downtime only. The customer has to publish the ownership and certificate records among the
    /// [DNS records](Domain::dns_records).
    PreVerifying,
    /// Zero downtime only. The domain resolves, and is ready for the customer to publish the origin
    /// records.
    PreVerified,
    /// The customer has to publish the [DNS records](Domain::dns_records).
    PendingDns,
    /// DNS is correct and the certificate is on its way.
    PendingTls,
    /// The domain is ready to serve.
    Active,
    /// Setup failed. The [`Reason`] tells why.
    NeedsAttention,
    /// The domain is being deleted from Laravel Cloud.
    Removing,
}

impl State {
    pub(crate) const ALL: [Self; 8] = [
        Self::Provisioning,
        Self::PreVerifying,
        Self::PreVerified,
        Self::PendingDns,
        Self::PendingTls,
        Self::Active,
        Self::NeedsAttention,
        Self::Removing,
    ];

    pub(crate) const fn is_pending(self) -> bool {
        matches!(
            self,
            Self::PreVerifying | Self::PreVerified | Self::PendingDns | Self::PendingTls
        )
    }
}

/// How the customer uses Cloudflare for a domain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum Cloudflare {
    /// Not at all.
    #[default]
    None,
    /// Cloudflare hosts the domain's DNS, without its proxy.
    Dns,
    /// Cloudflare hosts the domain's DNS and proxies the hostname.
    Proxy,
}

/// Which way to redirect between a hostname and its `www.` name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum WwwRedirect {
    /// From `example.com` to `www.example.com`.
    RootToWww,
    /// From `www.example.com` to `example.com`.
    WwwToRoot,
}

/// What an owner chooses when they [add a hostname](HasCustomDomains::add_custom_domain_with). It
/// can't change afterwards. The default is a domain without any of these.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(Deserialize), serde(default, deny_unknown_fields))]
pub struct DomainOptions {
    /// Whether Laravel Cloud verifies the domain before the customer switches their DNS.
    pub zero_downtime: bool,
    /// How the customer uses Cloudflare.
    pub cloudflare: Cloudflare,
    /// Connects the `www.` name too, and redirects one name to the other.
    pub www_redirect: Option<WwwRedirect>,
    /// Whether the domain also covers its subdomains.
    pub wildcard: bool,
}

/// A problem that the customer can act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Laravel Cloud refused the hostname, usually because it's connected elsewhere.
    HostnameUnavailable,
    /// Laravel Cloud stopped trying to connect the domain, or no longer has it.
    SetupFailed,
    /// An active domain is no longer fully verified. It keeps resolving.
    NotReady,
}

/// A problem that only you can fix. Don't show it to customers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum OperatorError {
    /// Laravel Cloud refused the token.
    Unauthorized,
    /// The token can't reach the environment.
    EnvironmentUnavailable,
    /// The domain belongs to another environment than the configured one.
    EnvironmentMismatch,
    /// Laravel Cloud rejected the request.
    RequestRejected,
    /// The environment's domain list exceeded the package's 100-page limit.
    PaginationLimitExceeded,
    /// Laravel Cloud has the domain, but it may not be ours.
    CreateUnconfirmed,
}

/// A DNS record that the customer has to publish.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsRecord {
    /// The type, such as `A`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The full name of the record.
    pub name: String,
    /// The value of the record.
    pub value: String,
    /// What the record is for: `ownership`, `certificate` or `origin`.
    pub purpose: String,
}

/// A hostname that belongs to one owner. Its JSON leaves out what customers shouldn't see.
#[model(table = "cloud_domains")]
pub struct Domain {
    /// The ID.
    pub id: Uuid,
    /// The morph name of the owner's model, such as `team`.
    pub owner_type: String,
    /// The owner's key, as text.
    pub owner_id: String,
    /// The hostname, in lowercase.
    pub hostname: String,
    /// Whether Laravel Cloud verifies the domain before the customer switches their DNS.
    pub zero_downtime: bool,
    /// How the customer uses Cloudflare.
    pub cloudflare: Cloudflare,
    /// Which way to redirect between the hostname and its `www.` name, if the domain covers both.
    pub www_redirect: Option<WwwRedirect>,
    /// Whether the domain also covers the subdomains of its hostname.
    pub wildcard: bool,
    /// Where the domain is in its lifecycle.
    pub state: State,
    /// What the customer has to fix, if anything.
    pub reason: Option<Reason>,

    /// What you have to fix, if anything. `cloud-domains:status` explains it.
    #[serde(skip)]
    pub operator_error: Option<OperatorError>,
    #[serde(skip)]
    pub(crate) environment_id: String,
    #[serde(skip)]
    pub(crate) cloud_id: Option<String>,
    #[serde(skip)]
    pub(crate) attempt: i32,
    #[serde(skip)]
    pub(crate) create_sent_at: Option<Timestamp>,
    #[serde(skip)]
    pub(crate) create_refused_at: Option<Timestamp>,

    /// The hostname's status, as Laravel Cloud returned it.
    pub hostname_status: Option<String>,
    /// The certificate's status, as Laravel Cloud returned it.
    pub ssl_status: Option<String>,
    /// The origin's status, as Laravel Cloud returned it.
    pub origin_status: Option<String>,

    #[column("dns_records")]
    #[serde(rename = "dns_records")]
    pub(crate) records: Option<Json<Vec<DnsRecord>>>,

    /// When the domain became active.
    pub activated_at: Option<Timestamp>,
    /// When Laravel Cloud last told us the domain's status.
    pub checked_at: Option<Timestamp>,
    /// When the next check is due.
    pub next_check_at: Option<Timestamp>,
    /// When the owner added the domain.
    pub created_at: Timestamp,
    /// When the domain last changed.
    pub updated_at: Timestamp,
}

impl Domain {
    /// The records that Laravel Cloud asks the customer to publish. It's empty until a job has
    /// created the domain there. While a domain is [`State::PreVerifying`], it leaves out the origin
    /// records, so that the customer doesn't switch too early.
    #[must_use]
    pub fn dns_records(&self) -> &[DnsRecord] {
        self.records.as_ref().map_or(&[], |records| &records.0)
    }

    /// Whether the domain is active. A [pre-verified](State::PreVerified) domain isn't, but resolves
    /// too.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.state == State::Active
    }

    pub(crate) const fn options(&self) -> DomainOptions {
        DomainOptions {
            zero_downtime: self.zero_downtime,
            cloudflare: self.cloudflare,
            www_redirect: self.www_redirect,
            wildcard: self.wildcard,
        }
    }

    /// The `www.` name, if the domain covers it.
    pub(crate) fn www_name(&self) -> Option<String> {
        self.www_redirect.map(|_| with_www(&self.hostname))
    }

    /// Loads the owner, or returns `None` if it's gone or another kind of model.
    pub async fn owner<T: HasCustomDomains>(&self) -> laravel::Result<Option<T>> {
        crate::owner::load(self).await
    }

    /// Queues a check of the domain, for when the customer asks for one. If its setup failed,
    /// this starts the setup again.
    pub async fn verify(&mut self) -> laravel::Result<()> {
        CloudDomains::resolve().await?.request_check(self).await
    }

    /// Stops resolving the domain now, and queues its removal from Laravel Cloud. The hostname is
    /// free again after that. Removing a domain twice is fine.
    pub async fn remove(&mut self) -> laravel::Result<()> {
        CloudDomains::resolve().await?.request_removal(self).await
    }
}
