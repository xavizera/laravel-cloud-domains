use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{Action, CloudDomain, CloudName, Outcome};
use crate::hostname::with_www;
use crate::{Cloudflare, DnsRecord, DomainOptions};

/// Laravel Cloud, in memory.
#[derive(Default)]
pub(crate) struct Memory {
    contents: Mutex<Contents>,
}

#[derive(Default)]
struct Contents {
    domains: BTreeMap<String, CloudDomain>,
    /// The ID that each idempotency key created.
    keys: BTreeMap<String, String>,
}

impl Memory {
    pub(super) fn create(&self, hostname: &str, options: DomainOptions, idempotency_key: &str) -> Outcome {
        let mut contents = self.contents();
        let next = format!("fake-{}", contents.keys.len() + 1);
        let id = contents
            .keys
            .entry(idempotency_key.to_owned())
            .or_insert_with(|| next.clone())
            .clone();
        if id == next {
            let stage = if options.zero_downtime {
                "pre_verification"
            } else {
                "origin"
            };
            contents
                .domains
                .insert(id.clone(), domain(&id, hostname, options, stage, ["pending"; 3]));
        }

        Outcome::found(contents.domains.get(&id).cloned().into_iter().collect())
    }

    pub(super) fn list(&self) -> Outcome {
        Outcome::found(self.contents().domains.values().cloned().collect())
    }

    pub(super) fn get(&self, id: &str) -> Outcome {
        match self.contents().domains.get(id) {
            Some(domain) => Outcome::found(vec![domain.clone()]),
            None => Outcome::new(Action::ConfirmMissing),
        }
    }

    pub(super) fn delete(&self, id: &str) -> Outcome {
        self.contents().domains.remove(id);

        Outcome::found(Vec::new())
    }

    /// Sets the statuses of the hostname, the certificate and the origin.
    pub(crate) fn report(&self, id: &str, hostname: &str, options: DomainOptions, statuses: [&str; 3]) {
        self.contents()
            .domains
            .insert(id.to_owned(), domain(id, hostname, options, "origin", statuses));
    }

    fn contents(&self) -> MutexGuard<'_, Contents> {
        self.contents.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Every name that the domain covers has the same statuses.
fn domain(id: &str, hostname: &str, options: DomainOptions, stage: &str, statuses: [&str; 3]) -> CloudDomain {
    let covered = |name: &str| CloudName {
        statuses: statuses.map(|status| Some(status.to_owned())),
        records: Some(records(name, options)),
    };

    CloudDomain {
        id: id.to_owned(),
        name: hostname.to_owned(),
        stage: Some(stage.to_owned()),
        root: covered(hostname),
        www: options.www_redirect.map(|_| covered(&with_www(hostname))),
        wildcard: options.wildcard.then(|| covered(&format!("*.{hostname}"))),
    }
}

/// The records of one of the names that a domain covers.
fn records(name: &str, options: DomainOptions) -> Vec<DnsRecord> {
    let record = |kind: &str, name: &str, value: &str, purpose: &str| DnsRecord {
        kind: kind.to_owned(),
        name: name.to_owned(),
        value: value.to_owned(),
        purpose: purpose.to_owned(),
    };
    // A wildcard shares these records with its hostname.
    let base = name.strip_prefix("*.").unwrap_or(name);
    let mut records = Vec::new();

    let is_proxied = options.cloudflare == Cloudflare::Proxy;
    if options.zero_downtime && !is_proxied {
        let name = format!("_cf-custom-hostname.{base}");
        records.push(record("TXT", &name, "fake-token", "ownership"));
    }
    if options.zero_downtime || options.wildcard || is_proxied {
        let (name, value) = (format!("_acme-challenge.{base}"), format!("{base}.dcv.example.net"));
        records.push(record("CNAME", &name, &value, "certificate"));
    }
    records.push(if options.cloudflare == Cloudflare::None {
        record("A", name, "203.0.113.10", "origin")
    } else {
        record("CNAME", name, "target.example.net", "origin")
    });

    records
}
