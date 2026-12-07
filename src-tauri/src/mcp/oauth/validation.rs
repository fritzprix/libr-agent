//! Pure security validation shared by the OAuth modules.

fn is_private_or_local_host(host: &str) -> bool {
    if host.is_empty() || host == "localhost" || host == "127.0.0.1" {
        return true;
    }

    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return ip.is_loopback()
            || ip.is_unspecified()
            || ip.is_multicast()
            || match ip {
                std::net::IpAddr::V4(ipv4) => ipv4.is_private() || ipv4.is_link_local(),
                std::net::IpAddr::V6(ipv6) => {
                    let octets = ipv6.octets();
                    let first = octets[0];
                    // ULA (fc00::/7) or link-local unicast (fe80::/10)
                    first == 0xfc || first == 0xfd || (first == 0xfe && (octets[1] & 0xc0) == 0x80)
                }
            };
    }

    false
}

/// Rejects non-HTTPS OAuth endpoints and hosts on private/local networks.
pub(super) fn validate_oauth_https_endpoint(url_str: &str, label: &str) -> Result<(), String> {
    let parsed = url::Url::parse(url_str).map_err(|e| format!("Invalid {label} URL: {e}"))?;

    if parsed.scheme() != "https" {
        return Err(format!("{label} must use HTTPS scheme for security"));
    }

    let host = parsed.host_str().unwrap_or("");
    if is_private_or_local_host(host) {
        return Err(format!(
            "Security violation: Local/private {label} is not allowed"
        ));
    }

    Ok(())
}

/// Constant-time byte comparison to prevent timing attacks.
/// Note: Early return on length mismatch is acceptable here because
/// the CSRF token length is fixed and public knowledge, meaning
/// it does not leak any secret information.
pub(super) fn constant_time_compare(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut result = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        result |= x ^ y;
    }
    result == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_oauth_https_endpoint_rejects_private_hosts() {
        assert!(validate_oauth_https_endpoint(
            "http://auth.example.com/authorize",
            "authorization endpoint"
        )
        .is_err());
        assert!(validate_oauth_https_endpoint(
            "https://127.0.0.1/authorize",
            "authorization endpoint"
        )
        .is_err());
        assert!(
            validate_oauth_https_endpoint("https://169.254.169.254/token", "token endpoint")
                .is_err()
        );
        assert!(validate_oauth_https_endpoint(
            "https://auth.example.com/authorize",
            "authorization endpoint"
        )
        .is_ok());
    }

    #[test]
    fn test_constant_time_compare() {
        assert!(constant_time_compare(b"hello", b"hello"));
        assert!(!constant_time_compare(b"hello", b"world"));
        assert!(!constant_time_compare(b"hello", b"helloo"));
    }
}
