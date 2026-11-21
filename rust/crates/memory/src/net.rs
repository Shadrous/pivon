//! Shared network address helpers used across crates.

/// Returns true when `host` refers to the local loopback interface
/// (`localhost`, `127.0.0.0/8`, `::1`, with optional IPv6 brackets).
pub fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

/// Returns true when `url` targets a loopback host.
pub fn is_loopback_url(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(is_loopback_host)
}
