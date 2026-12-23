//! The Laravel Cloud requests that the package needs.
//!
//! Every response becomes an [`Outcome`], so response bodies and tokens never reach logs or errors.

mod client;
mod memory;

use std::time::Duration;

use serde_json::Value;

use crate::{DnsRecord, DomainOptions, OperatorError};

pub(crate) use client::Client;
#[cfg(test)]
pub(crate) use client::{Operation, action_for};
pub(crate) use memory::Memory;

/// Laravel Cloud, or the fake that replaces it in tests.
pub(crate) enum Cloud {
    Live(Client),
    Fake(Memory),
}

impl Cloud {
    pub(crate) async fn create(
        &self,
        environment: &str,
        hostname: &str,
        options: DomainOptions,
        idempotency_key: &str,
    ) -> Outcome {
        match self {
            Self::Live(client) => client.create(environment, hostname, options, idempotency_key).await,
            Self::Fake(memory) => memory.create(hostname, options, idempotency_key),
        }
    }

    /// Lists every domain in the environment, including those that the package didn't create.
    pub(crate) async fn list(&self, environment: &str) -> Outcome {
        match self {
            Self::Live(client) => client.list(environment).await,
            Self::Fake(memory) => memory.list(),
        }
    }

    pub(crate) async fn get(&self, id: &str) -> Outcome {
        match self {
            Self::Live(client) => client.get(id).await,
            Self::Fake(memory) => memory.get(id),
        }
    }

    pub(crate) async fn verify(&self, id: &str) -> Outcome {
        match self {
            Self::Live(client) => client.verify(id).await,
            Self::Fake(memory) => memory.get(id),
        }
    }

    pub(crate) async fn delete(&self, id: &str) -> Outcome {
        match self {
            Self::Live(client) => client.delete(id).await,
            Self::Fake(memory) => memory.delete(id),
        }
    }
}

/// What to do with the result of a request, as shared/specifications/cloud-api.md describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Ok,
    Retry,
    RetryLimited,
    Find,
    ConfirmMissing,
    Operator,
    PaginationLimit,
    Ignore,
}

/// The result of a request.
#[derive(Debug)]
pub(crate) struct Outcome {
    pub(crate) action: Action,
    pub(crate) domains: Vec<CloudDomain>,
    /// The HTTP status, if a response arrived.
    pub(crate) status: Option<u16>,
    pub(crate) retry_after: Option<Duration>,
}

impl Outcome {
    pub(crate) const fn new(action: Action) -> Self {
        Self {
            action,
            domains: Vec::new(),
            status: None,
            retry_after: None,
        }
    }

    pub(crate) const fn found(domains: Vec<CloudDomain>) -> Self {
        Self {
            action: Action::Ok,
            domains,
            status: None,
            retry_after: None,
        }
    }

    /// Returns the domain of a request that answers with one.
    pub(crate) fn domain(&self) -> Option<&CloudDomain> {
        self.domains.first().filter(|_| self.action == Action::Ok)
    }

    /// Returns the problem that only the operator can fix, if that's why the request failed.
    pub(crate) const fn operator_error(&self) -> Option<OperatorError> {
        match (self.action, self.status) {
            (Action::PaginationLimit, _) => Some(OperatorError::PaginationLimitExceeded),
            (Action::Operator, Some(401 | 403)) => Some(OperatorError::Unauthorized),
            (Action::Operator, Some(404)) => Some(OperatorError::EnvironmentUnavailable),
            (Action::Operator, _) => Some(OperatorError::RequestRejected),
            _ => None,
        }
    }

    pub(crate) fn find_by_id(&self, id: &str) -> Option<&CloudDomain> {
        self.domains.iter().find(|domain| domain.id == id)
    }

    /// Finds a domain by its normalized hostname.
    pub(crate) fn find_by_name(&self, name: &str) -> Option<&CloudDomain> {
        self.domains
            .iter()
            .find(|domain| domain.name.eq_ignore_ascii_case(name))
    }
}

/// A domain as Laravel Cloud describes it.
#[derive(Clone, Debug, Default)]
pub(crate) struct CloudDomain {
    pub(crate) id: String,
    pub(crate) name: String,
    /// `None` in lists.
    pub(crate) stage: Option<String>,
    /// What applies to the hostname itself.
    pub(crate) root: CloudName,
    /// These two are `None` in lists.
    pub(crate) www: Option<CloudName>,
    pub(crate) wildcard: Option<CloudName>,
}

/// One of the names that a domain covers.
#[derive(Clone, Debug, Default)]
pub(crate) struct CloudName {
    /// The statuses of the hostname, the certificate and the origin.
    pub(crate) statuses: [Option<String>; 3],
    /// `None` when the response had no records, as in lists.
    pub(crate) records: Option<Vec<DnsRecord>>,
}

impl CloudDomain {
    /// Reads a domain from an API resource.
    pub(crate) fn parse(resource: &Value) -> Option<Self> {
        let attributes = resource["attributes"].as_object()?;
        let text = |name: &str| attributes.get(name).and_then(Value::as_str).map(str::to_owned);
        let name = |name: &str| attributes.get(name).and_then(CloudName::parse);

        Some(Self {
            id: filled(&resource["id"])?,
            name: text("name").unwrap_or_default(),
            stage: text("stage"),
            root: CloudName::parse(&resource["attributes"])?,
            www: name("www"),
            wildcard: name("wildcard"),
        })
    }

    /// Combines the statuses of every name that the options ask for.
    pub(crate) fn statuses(&self, options: DomainOptions) -> [Option<String>; 3] {
        let names = self.names(options);

        std::array::from_fn(|index| {
            let statuses: Vec<_> = names
                .iter()
                .map(|name| name.and_then(|name| name.statuses[index].as_deref()))
                .collect();

            combine(&statuses).map(str::to_owned)
        })
    }

    /// Lists the records of every name that the options ask for, each only once. Returns `None` if
    /// the response had none, as in lists.
    pub(crate) fn records(&self, options: DomainOptions) -> Option<Vec<DnsRecord>> {
        let lists: Vec<_> = self
            .names(options)
            .into_iter()
            .flatten()
            .filter_map(|name| name.records.as_ref())
            .collect();
        if lists.is_empty() {
            return None;
        }

        let mut records: Vec<DnsRecord> = Vec::new();
        for record in lists.into_iter().flatten() {
            let repeats = |other: &DnsRecord| {
                (&other.kind, &other.name, &other.value) == (&record.kind, &record.name, &record.value)
            };
            if !records.iter().any(repeats) {
                records.push(record.clone());
            }
        }

        Some(records)
    }

    /// The names that the options ask for. One that the response lacks is `None`.
    fn names(&self, options: DomainOptions) -> Vec<Option<&CloudName>> {
        let mut names = vec![Some(&self.root)];
        if options.www_redirect.is_some() {
            names.push(self.www.as_ref());
        }
        if options.wildcard {
            names.push(self.wildcard.as_ref());
        }

        names
    }
}

impl CloudName {
    fn parse(value: &Value) -> Option<Self> {
        let attributes = value.as_object()?;
        let status = |name: &str| attributes.get(name).and_then(Value::as_str).map(str::to_owned);

        Some(Self {
            statuses: ["hostname_status", "ssl_status", "origin_status"].map(status),
            records: attributes
                .get("dns_records")
                .filter(|records| records.is_object())
                .map(parse_records),
        })
    }
}

/// Combines one status of several names: a failure if any has one, else the first that isn't
/// verified.
fn combine<'a>(statuses: &[Option<&'a str>]) -> Option<&'a str> {
    statuses
        .iter()
        .find(|status| is_failure(**status))
        .or_else(|| statuses.iter().find(|status| **status != Some("verified")))
        .copied()
        .unwrap_or(Some("verified"))
}

/// Whether Laravel Cloud stopped trying.
pub(crate) fn is_failure(status: Option<&str>) -> bool {
    matches!(status, Some("failed" | "disabled"))
}

/// Lists the records to show to the customer, in a stable order.
pub(crate) fn parse_records(records: &Value) -> Vec<DnsRecord> {
    let origin = if records["origin"].is_null() {
        "origin_cname"
    } else {
        "origin"
    };

    std::iter::once((&records["pre_verification"], "ownership"))
        .chain(
            records["ssl"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|record| (record, "certificate")),
        )
        .chain([(&records["dcv"], "certificate"), (&records[origin], "origin")])
        .filter_map(|(record, purpose)| {
            Some(DnsRecord {
                kind: filled(&record["type"])?,
                name: filled(&record["name"])?,
                value: filled(&record["value"])?,
                purpose: purpose.to_owned(),
            })
        })
        .collect()
}

fn filled(value: &Value) -> Option<String> {
    value.as_str().filter(|text| !text.is_empty()).map(str::to_owned)
}
