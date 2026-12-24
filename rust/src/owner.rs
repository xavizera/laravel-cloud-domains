use std::future::Future;

use laravel::db::{self, Builder};
use laravel::model::Model;
use serde::de::DeserializeOwned;

use crate::hostname::{self, parent};
use crate::lifecycle::{CLOUD_HOSTS, CloudDomains};
use crate::{AddDomainError, Domain, DomainOptions, State};

/// A model that owns domains. Implement it with an empty block: `impl HasCustomDomains for Team {}`.
///
/// Its key may be an integer, a UUID, a ULID or a string. The package stores the model's morph
/// name, so set one with `#[model(morph = "..")]` before you rename the model.
pub trait HasCustomDomains: Model {
    /// Adds a hostname and queues its setup, or returns the domain if this owner already has it.
    /// The first owner to add a hostname holds it until they remove it.
    ///
    /// # Errors
    ///
    /// Fails with [`AddDomainError::Hostname`] if the owner can't have the hostname.
    fn add_custom_domain(&self, hostname: &str) -> impl Future<Output = Result<Domain, AddDomainError>> + Send {
        self.add_custom_domain_with(hostname, DomainOptions::default())
    }

    /// Adds a hostname as [`add_custom_domain`](Self::add_custom_domain) does, with options. They
    /// can't change afterwards: if this owner already has the domain, it keeps the ones it has.
    ///
    /// # Errors
    ///
    /// Fails with [`AddDomainError::Hostname`] if the owner can't have the hostname, or another name
    /// that the options cover.
    fn add_custom_domain_with(
        &self,
        hostname: &str,
        options: DomainOptions,
    ) -> impl Future<Output = Result<Domain, AddDomainError>> + Send {
        let owner_id = key(self);

        async move {
            CloudDomains::resolve()
                .await?
                .add(Self::META.morph, &owner_id, hostname, options)
                .await
        }
    }

    /// Returns a query of this owner's domains.
    fn custom_domains(&self) -> Builder<Domain> {
        Domain::query()
            .filter(Domain::owner_type.eq(Self::META.morph))
            .filter(Domain::owner_id.eq(key(self)))
    }
}

/// Returns the active or pre-verified domain for a request's host along with its owner, or `None` if
/// there is no such domain, its owner is gone, or its owner is another kind of model. The host may
/// also be the domain's `www.` name or a subdomain, if the domain covers them. It reads only the
/// database, and skips even that for `*.laravel.cloud`.
pub async fn resolve<T: HasCustomDomains>(hostname: &str) -> laravel::Result<Option<(Domain, T)>> {
    // The other reserved hostnames still need the query, because a customer may have connected one
    // before it was reserved.
    let Ok(hostname) = hostname::parse(hostname, &[CLOUD_HOSTS.to_owned()]) else {
        return Ok(None);
    };
    let domains = Domain::query()
        .filter(Domain::hostname.is_in([Some(hostname.as_str()), parent(&hostname)].into_iter().flatten()))
        .filter(Domain::state.is_in([State::Active, State::PreVerified]))
        .get()
        .await?;
    let exact = domains.iter().find(|domain| domain.hostname == hostname);
    let covering = || {
        domains
            .iter()
            .find(|domain| domain.wildcard || domain.www_name().as_ref() == Some(&hostname))
    };
    // If the owner of this one is gone, the other may belong to somebody else.
    let Some(domain) = exact.or_else(covering).cloned() else {
        return Ok(None);
    };

    Ok(load(&domain).await?.map(|owner| (domain, owner)))
}

pub(crate) async fn load<T: HasCustomDomains>(domain: &Domain) -> laravel::Result<Option<T>> {
    if domain.owner_type != T::META.morph {
        return Ok(None);
    }
    let Some(key) = parse_key::<T::Key>(&domain.owner_id) else {
        return Ok(None);
    };

    let mut query = db::table(T::META.table).filter(T::META.key.eq(key));
    if let Some(connection) = T::META.connection {
        query = query.connection(connection);
    }

    query.first().await
}

fn key<T: Model>(owner: &T) -> String {
    T::META.key.get(owner).to_string()
}

/// Reads a key that was stored as text: a string, UUID or ULID, or else a number.
fn parse_key<K: DeserializeOwned>(text: &str) -> Option<K> {
    serde_json::from_value(text.into())
        .or_else(|_| serde_json::from_str(text))
        .ok()
}
