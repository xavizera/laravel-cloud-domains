//! The Laravel Cloud requests that the package needs.
//!
//! Every response becomes an [`Outcome`], so response bodies and tokens never reach logs or errors.

mod client;
mod memory;

use std::time::Duration;

use serde_json::Value;

use crate::{DnsRecord, OperatorError};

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
    pub(crate) async fn create(&self, environment: &str, hostname: &str, idempotency_key: &str) -> Outcome {
        match self {
            Self::Live(client) => client.create(environment, hostname, idempotency_key).await,
            Self::Fake(memory) => memory.create(hostname, idempotency_key),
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
    pub(crate) hostname_status: Option<String>,
    pub(crate) ssl_status: Option<String>,
    pub(crate) origin_status: Option<String>,
    /// `None` when the response had no records, as in lists.
    pub(crate) records: Option<Vec<DnsRecord>>,
}

impl CloudDomain {
    /// Reads a domain from an API resource.
    pub(crate) fn parse(resource: &Value) -> Option<Self> {
        let attributes = resource["attributes"].as_object()?;
        let text = |name: &str| attributes.get(name).and_then(Value::as_str).map(str::to_owned);

        Some(Self {
            id: filled(&resource["id"])?,
            name: text("name").unwrap_or_default(),
            hostname_status: text("hostname_status"),
            ssl_status: text("ssl_status"),
            origin_status: text("origin_status"),
            records: attributes
                .get("dns_records")
                .filter(|records| records.is_object())
                .map(parse_records),
        })
    }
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
