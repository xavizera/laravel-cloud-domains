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
    /// Another owner has it, or its removal hasn't finished.
    #[error("This domain name is not available.")]
    #[status(422)]
    Unavailable,
}

/// A setting is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("set LARAVEL_CLOUD_API_TOKEN and LARAVEL_CLOUD_ENVIRONMENT_ID")]
pub struct NotConfigured;
