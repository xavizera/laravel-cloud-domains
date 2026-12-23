use std::fmt;

use laravel::errors::Status;

/// Why an owner can't have a hostname. The messages are fit to show to customers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, Status)]
#[non_exhaustive]
pub enum HostnameError {
    /// It isn't a valid domain name.
    #[error("This is not a valid domain name.")]
    #[status(422)]
    Invalid,
    /// It's in the list of reserved hostnames.
    #[error("This domain name is reserved.")]
    #[status(422)]
    Reserved,
    /// Another owner has it or a name that overlaps with it, or its removal hasn't finished.
    #[error("This domain name is not available.")]
    #[status(422)]
    Unavailable,
}

/// A setting is missing. The message names only the ones that are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum NotConfigured {
    /// The API token is missing.
    #[error("set LARAVEL_CLOUD_API_TOKEN")]
    Token,
    /// The environment ID is missing.
    #[error("set LARAVEL_CLOUD_ENVIRONMENT_ID")]
    Environment,
    /// Both are missing.
    #[error("set LARAVEL_CLOUD_API_TOKEN and LARAVEL_CLOUD_ENVIRONMENT_ID")]
    Both,
}

/// Why [`add_custom_domain`](crate::HasCustomDomains::add_custom_domain) failed.
///
/// `?` turns it into the [`laravel::Error`] of the problem inside it, so a handler that returns a
/// [`HostnameError`] responds with a `422`.
// It can't implement `std::error::Error`, because the framework would then convert it as a whole,
// which hides the problem's type and status.
#[derive(Debug)]
#[non_exhaustive]
pub enum AddDomainError {
    /// The owner can't have the hostname. Its message is fit to show to customers.
    Hostname(HostnameError),
    /// A setting is missing.
    NotConfigured(NotConfigured),
    /// Something else failed, such as the database.
    Other(laravel::Error),
}

impl fmt::Display for AddDomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hostname(error) => error.fmt(f),
            Self::NotConfigured(error) => error.fmt(f),
            Self::Other(error) => error.fmt(f),
        }
    }
}

impl From<HostnameError> for AddDomainError {
    fn from(error: HostnameError) -> Self {
        Self::Hostname(error)
    }
}

impl From<NotConfigured> for AddDomainError {
    fn from(error: NotConfigured) -> Self {
        Self::NotConfigured(error)
    }
}

impl From<laravel::Error> for AddDomainError {
    fn from(error: laravel::Error) -> Self {
        Self::Other(error)
    }
}

impl From<AddDomainError> for laravel::Error {
    #[track_caller]
    fn from(error: AddDomainError) -> Self {
        match error {
            AddDomainError::Hostname(error) => error.into(),
            AddDomainError::NotConfigured(error) => error.into(),
            AddDomainError::Other(error) => error,
        }
    }
}
