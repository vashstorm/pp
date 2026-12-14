use anyhow::{Result, bail, ensure};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::Arc,
};

/// Returns `true` only for globally routable unicast IP addresses, rejecting loopback, private,
/// link-local/IMDS (`169.254.0.0/16`, `fe80::/10`), IPv4-mapped IPv6, CGNAT, and reserved ranges.
pub(crate) fn is_public_routable_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !ip.is_loopback()
        && !ip.is_private()
        && !ip.is_link_local()
        && !ip.is_unspecified()
        && o[0] != 0 // entire 0.0.0.0/8 "this network"
        && !ip.is_broadcast()
        && !ip.is_multicast()
        && !ip.is_documentation()
        && !(o[0] == 100 && (o[1] & 0xc0) == 64) // 100.64.0.0/10 CGNAT
        && !(o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24 IETF protocol assignments
        && !(o[0] == 198 && (o[1] & 0xfe) == 18) // 198.18.0.0/15 benchmarking
        && o[0] < 240 // 240.0.0.0/4 reserved & future use
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_ipv4(v4);
    }
    let segs = ip.segments();
    // Reject IPv4-compatible addresses (`::/96`), loopback (`::1`), and unspecified (`::`).
    if segs[0..6] == [0, 0, 0, 0, 0, 0] {
        return false;
    }
    // Reject NAT64 well-known (`64:ff9b::/96`) and local-use (`64:ff9b:1::/48`) prefixes.
    if segs[0] == 0x0064 && segs[1] == 0xff9b {
        return false;
    }
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    // Unique local (`fc00::/7`), link-local (`fe80::/10`), deprecated site-local (`fec0::/10`).
    if (segs[0] & 0xfe00) == 0xfc00 || (segs[0] & 0xffc0) == 0xfe80 || (segs[0] & 0xffc0) == 0xfec0
    {
        return false;
    }
    // Discard-only (`100::/64`) and documentation (`2001:db8::/32`).
    if (segs[0] == 0x0100 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0)
        || (segs[0] == 0x2001 && segs[1] == 0x0db8)
    {
        return false;
    }
    true
}

#[cfg(debug_assertions)]
pub(crate) fn debug_allowed_loopback_addr() -> Option<std::net::SocketAddr> {
    let raw = std::env::var("PP_TEST_ALLOW_LOOPBACK_READ_ADDR").ok()?;
    let addr = raw.trim().parse::<std::net::SocketAddr>().ok()?;
    addr.ip().is_loopback().then_some(addr)
}

#[cfg(not(debug_assertions))]
pub(crate) fn debug_allowed_loopback_addr() -> Option<std::net::SocketAddr> {
    None
}

pub(crate) fn validate_read_url(
    url: &reqwest::Url,
    allow_loopback: bool,
    allowed_loopback_addr: Option<std::net::SocketAddr>,
) -> Result<()> {
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none(),
        "read URL requires HTTP/HTTPS without embedded credentials"
    );
    let Some(host) = url.host_str() else {
        bail!("read URL missing host");
    };
    let host_unbracketed = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = host_unbracketed.parse::<IpAddr>() {
        let exact_debug_match = allowed_loopback_addr.is_some_and(|allowed| {
            ip == allowed.ip() && url.port_or_known_default() == Some(allowed.port())
        });
        let ok =
            (allow_loopback && ip.is_loopback()) || exact_debug_match || is_public_routable_ip(ip);
        ensure!(ok, "read URL targets a non-public IP address");
    } else {
        let lower = host_unbracketed.trim_end_matches('.').to_ascii_lowercase();
        let is_local_name = lower == "localhost"
            || lower.ends_with(".localhost")
            || lower == "localhost.localdomain";
        if lower == "metadata.google.internal" || (!allow_loopback && is_local_name) {
            bail!("read URL targets a restricted internal host");
        }
    }
    Ok(())
}

/// DNS resolver for web `read` requests that validates every resolved address before reqwest connects,
/// preventing DNS rebinding and mixed-record SSRF into loopback, IMDS, or private networks.
#[derive(Debug)]
pub(crate) struct SafeReadResolver {
    allow_loopback: bool,
    allowed_loopback_ip: Option<IpAddr>,
}

impl SafeReadResolver {
    pub(crate) fn new(
        allow_loopback: bool,
        allowed_loopback_addr: Option<std::net::SocketAddr>,
    ) -> Arc<Self> {
        Arc::new(Self {
            allow_loopback,
            allowed_loopback_ip: allowed_loopback_addr.map(|addr| addr.ip()),
        })
    }
}

impl Resolve for SafeReadResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        let allow_loopback = self.allow_loopback;
        let allowed_loopback_ip = self.allowed_loopback_ip;
        Box::pin(async move {
            let mut resolved = Vec::new();
            let addrs = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|err| Box::new(err) as Box<dyn std::error::Error + Send + Sync>)?;
            let literal_host_ip = host.parse::<IpAddr>().ok();
            for addr in addrs {
                let ip = addr.ip();
                let exact_debug_ip = allowed_loopback_ip
                    .is_some_and(|allowed| literal_host_ip == Some(allowed) && ip == allowed);
                let allowed = (allow_loopback && ip.is_loopback())
                    || exact_debug_ip
                    || is_public_routable_ip(ip);
                if !allowed {
                    return Err(Box::new(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "read URL resolved to a non-public IP address",
                    ))
                        as Box<dyn std::error::Error + Send + Sync>);
                }
                resolved.push(addr);
            }
            if resolved.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::AddrNotAvailable,
                    "read URL resolved to no addresses",
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            let iter: Addrs = Box::new(resolved.into_iter());
            Ok(iter)
        })
    }
}
