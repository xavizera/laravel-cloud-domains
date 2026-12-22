use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{Action, CloudDomain, Outcome};
use crate::DnsRecord;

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
    pub(super) fn create(&self, hostname: &str, idempotency_key: &str) -> Outcome {
        let mut contents = self.contents();
        let next = format!("fake-{}", contents.keys.len() + 1);
        let id = contents
            .keys
            .entry(idempotency_key.to_owned())
            .or_insert_with(|| next.clone())
            .clone();
        if id == next {
            contents.domains.insert(id.clone(), domain(&id, hostname, "pending"));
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

    pub(crate) fn report(&self, id: &str, hostname: &str, status: &str) {
        self.contents()
            .domains
            .insert(id.to_owned(), domain(id, hostname, status));
    }

    fn contents(&self) -> MutexGuard<'_, Contents> {
        self.contents.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn domain(id: &str, hostname: &str, status: &str) -> CloudDomain {
    let status = Some(status.to_owned());

    CloudDomain {
        id: id.to_owned(),
        name: hostname.to_owned(),
        hostname_status: status.clone(),
        ssl_status: status.clone(),
        origin_status: status,
        records: Some(vec![DnsRecord {
            kind: "A".to_owned(),
            name: hostname.to_owned(),
            value: "203.0.113.10".to_owned(),
            purpose: "origin".to_owned(),
        }]),
    }
}
