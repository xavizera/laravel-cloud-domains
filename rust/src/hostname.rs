use crate::HostnameError;

const MAX_HOSTNAME: usize = 253;
const MAX_LABEL: usize = 63;

/// Normalizes a hostname that a customer entered or a request was made to.
pub(crate) fn parse(hostname: &str, reserved: &[String]) -> Result<String, HostnameError> {
    let hostname = normalize(hostname).ok_or(HostnameError::Invalid)?;

    let is_reserved = reserved.iter().any(|pattern| {
        let pattern = pattern.trim().to_ascii_lowercase();

        // `*.example.com` covers what ends in `.example.com`.
        hostname == pattern
            || pattern
                .strip_prefix('*')
                .is_some_and(|suffix| suffix.starts_with('.') && hostname.ends_with(suffix))
    });

    if is_reserved {
        Err(HostnameError::Reserved)
    } else {
        Ok(hostname)
    }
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
