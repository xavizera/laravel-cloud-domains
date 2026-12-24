use crate::{DomainOptions, HostnameError};

const MAX_HOSTNAME: usize = 253;
const MAX_LABEL: usize = 63;

/// Normalizes a hostname that a request was made to.
pub(crate) fn parse(hostname: &str, reserved: &[String]) -> Result<String, HostnameError> {
    parse_with(hostname, DomainOptions::default(), reserved)
}

/// Normalizes a hostname that a customer entered, and checks every name that its options cover.
pub(crate) fn parse_with(hostname: &str, options: DomainOptions, reserved: &[String]) -> Result<String, HostnameError> {
    let hostname = normalize(hostname).ok_or(HostnameError::Invalid)?;
    let www = match options.www_redirect {
        Some(_) if hostname.starts_with("www.") => return Err(HostnameError::Invalid),
        Some(_) => Some(normalize(&with_www(&hostname)).ok_or(HostnameError::Invalid)?),
        None => None,
    };

    let is_reserved = reserved.iter().any(|pattern| {
        let pattern = pattern.trim().to_ascii_lowercase();

        matches(&pattern, &hostname)
            || www.as_deref().is_some_and(|www| matches(&pattern, www))
            // A customer's wildcard would cover what is reserved below it.
            || (options.wildcard && is_below(&pattern, &hostname))
    });

    if is_reserved {
        Err(HostnameError::Reserved)
    } else {
        Ok(hostname)
    }
}

/// The name that a `www` redirect adds to a hostname.
pub(crate) fn with_www(hostname: &str) -> String {
    format!("www.{hostname}")
}

/// The hostnames above a hostname, nearest first, without its top-level domain.
pub(crate) fn parents(hostname: &str) -> Vec<&str> {
    std::iter::successors(parent(hostname), |name| parent(name))
        .filter(|name| name.contains('.'))
        .collect()
}

/// The hostname without its first label.
pub(crate) fn parent(hostname: &str) -> Option<&str> {
    hostname.split_once('.').map(|(_, parent)| parent)
}

/// Whether a reserved pattern covers a hostname. `*.example.com` covers what ends in `.example.com`.
fn matches(pattern: &str, hostname: &str) -> bool {
    hostname == pattern
        || pattern
            .strip_prefix('*')
            .is_some_and(|suffix| suffix.starts_with('.') && hostname.ends_with(suffix))
}

/// Whether a name is a subdomain of a hostname, at any depth.
pub(crate) fn is_below(name: &str, hostname: &str) -> bool {
    name.strip_suffix(hostname).is_some_and(|start| start.ends_with('.'))
}

/// Returns `None` if the hostname can't be a customer's domain.
fn normalize(hostname: &str) -> Option<String> {
    let hostname = hostname
        .trim_matches([' ', '\t', '\n', '\r', '\0', '\x0b'])
        .to_ascii_lowercase();
    let hostname = hostname.strip_suffix('.').unwrap_or(&hostname);

    // The last label of an IPv4 address is a number, and no top-level domain is.
    let (_, last) = hostname.rsplit_once('.')?;
    let valid = hostname.len() <= MAX_HOSTNAME
        && hostname.split('.').all(is_label)
        && !last.bytes().all(|byte| byte.is_ascii_digit());

    valid.then(|| hostname.to_owned())
}

fn is_label(label: &str) -> bool {
    (1..=MAX_LABEL).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}
