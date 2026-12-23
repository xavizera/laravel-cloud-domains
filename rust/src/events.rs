//! The events that tell your application about changes. Listeners receive them after the change
//! commits, once per change.

use laravel::event::Event;
use laravel::queue::Queueable;
use laravel::str::Uuid;

use crate::Domain;

/// A zero downtime domain is verified and resolves, so the customer can publish its origin records.
#[derive(Event, Queueable)]
pub struct DomainPreVerified {
    /// The domain.
    pub domain: Domain,
}

/// A domain is ready to serve its owner.
#[derive(Event, Queueable)]
pub struct DomainActivated {
    /// The domain.
    pub domain: Domain,
}

/// An active domain no longer resolves, because it is being removed or is gone from Laravel Cloud.
#[derive(Event, Queueable)]
pub struct DomainDeactivated {
    /// The domain.
    pub domain: Domain,
}

/// The setup of a domain failed, or an active domain is no longer fully verified. The domain's
/// `reason` tells which.
#[derive(Event, Queueable)]
pub struct DomainNeedsAttention {
    /// The domain.
    pub domain: Domain,
}

/// A domain can't continue until you fix a problem, such as an expired token. The domain's
/// `operator_error` tells which. Use it to alert yourself, and don't show it to customers.
///
/// There is one event for each affected domain. The same problem isn't reported again until it's
/// solved or another one replaces it.
#[derive(Event, Queueable)]
pub struct DomainNeedsOperator {
    /// The domain.
    pub domain: Domain,
}

/// A domain was removed and its hostname is free again. Its row no longer exists.
#[derive(Event, Queueable)]
pub struct DomainRemoved {
    /// The ID that the domain had.
    pub id: Uuid,
    /// The hostname.
    pub hostname: String,
    /// The morph name of the owner's model.
    pub owner_type: String,
    /// The owner's key, as text.
    pub owner_id: String,
}
