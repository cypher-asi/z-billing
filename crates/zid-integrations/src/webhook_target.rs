//! Where webhooks may be sent: public internet addresses only.
//!
//! A webhook URL is chosen by whoever configures an integration, and the
//! server fetches it from inside its own network, so it must never reach
//! loopback, private, link-local, ULA or cloud metadata addresses (SSRF).
//!
//! - Registration ([`check_webhook_url`]) checks the scheme and the host as
//!   written: IP literals by range, names by reserved suffix. It does not
//!   resolve DNS, because a name can be pointed elsewhere at any time later.
//! - Delivery ([`WebhookTarget::resolve`]) resolves the name, refuses the
//!   target if any address is forbidden, and the client is then pinned to
//!   exactly those addresses ([`pinned_client`]): a second lookup that DNS
//!   rebinding could answer differently never happens, and any other name
//!   fails to resolve. Redirects and proxies are off, so a receiver cannot
//!   bounce the request elsewhere.
//! - `allow_loopback` (local proofs only; the server refuses it on Vercel)
//!   admits loopback hosts and addresses, never any other private range.

use crate::{Error, Result};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::Url;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

/// Longest a webhook host name lookup may take.
const DNS_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest one delivery may take, connect included.
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(30);

/// IPv4 ranges a webhook may not reach: `(network, prefix length)`.
const FORBIDDEN_V4: &[([u8; 4], u8)] = &[
    ([0, 0, 0, 0], 8),        // "this network"
    ([10, 0, 0, 0], 8),       // private
    ([100, 64, 0, 0], 10),    // shared address space (CGNAT, Alibaba metadata)
    ([127, 0, 0, 0], 8),      // loopback
    ([168, 63, 129, 16], 32), // Azure WireServer
    ([169, 254, 0, 0], 16),   // link-local, cloud metadata 169.254.169.254
    ([172, 16, 0, 0], 12),    // private
    ([192, 0, 0, 0], 24),     // IETF protocol assignments
    ([192, 0, 2, 0], 24),     // documentation
    ([192, 88, 99, 0], 24),   // 6to4 relay anycast
    ([192, 168, 0, 0], 16),   // private
    ([198, 18, 0, 0], 15),    // benchmarking
    ([198, 51, 100, 0], 24),  // documentation
    ([203, 0, 113, 0], 24),   // documentation
    ([224, 0, 0, 0], 4),      // multicast
    ([240, 0, 0, 0], 4),      // reserved and broadcast
];

/// IPv6 ranges a webhook may not reach: `(network, prefix length)`.
const FORBIDDEN_V6: &[(Ipv6Addr, u8)] = &[
    (Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 0), 96), // unspecified, loopback, IPv4-compatible
    (Ipv6Addr::new(0x64, 0xff9b, 1, 0, 0, 0, 0, 0), 48), // local-use NAT64
    (Ipv6Addr::new(0x100, 0, 0, 0, 0, 0, 0, 0), 64), // discard
    (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 32), // Teredo
    (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0), 32), // documentation
    (Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7), // ULA, incl. AWS metadata fd00:ec2::254
    (Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 10), // link-local
    (Ipv6Addr::new(0xfec0, 0, 0, 0, 0, 0, 0, 0), 10), // site-local
    (Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0), 8), // multicast
];

/// Name suffixes that only resolve inside a private network.
const PRIVATE_NAME_SUFFIXES: &[&str] = &[".localhost", ".local", ".internal", ".home.arpa"];

/// A webhook URL that passed [`check_webhook_url`].
#[derive(Debug, Clone)]
pub(crate) struct WebhookTarget {
    url: Url,
    host: Host,
}

#[derive(Debug, Clone)]
enum Host {
    Ip(IpAddr),
    /// The name as the URL carries it (what the HTTP client will resolve).
    Name(String),
}

impl WebhookTarget {
    /// The checked URL.
    pub(crate) fn url(&self) -> &Url {
        &self.url
    }

    /// The addresses to connect to, every one allowed. IP literals need no
    /// lookup; names are resolved with a timeout and refused as a whole if
    /// any address is forbidden.
    pub(crate) async fn resolve(&self, allow_loopback: bool) -> Result<Vec<SocketAddr>> {
        let port = self
            .url
            .port_or_known_default()
            .ok_or_else(|| invalid("URL has no port"))?;
        let name = match &self.host {
            Host::Ip(ip) => return Ok(vec![SocketAddr::new(*ip, port)]),
            Host::Name(name) => name,
        };
        let lookup = tokio::net::lookup_host((name.as_str(), port));
        let addrs: Vec<SocketAddr> = tokio::time::timeout(DNS_TIMEOUT, lookup)
            .await
            .map_err(|_| Error::WebhookDeliveryFailed(format!("DNS lookup of {name} timed out")))?
            .map_err(|e| Error::WebhookDeliveryFailed(format!("DNS lookup of {name}: {e}")))?
            .collect();
        if addrs.is_empty() {
            return Err(Error::WebhookDeliveryFailed(format!(
                "{name} has no addresses"
            )));
        }
        for addr in &addrs {
            check_ip(addr.ip(), allow_loopback)
                .map_err(|_| invalid(&format!("{name} resolves to {}", addr.ip())))?;
        }
        Ok(addrs)
    }

    /// The host name the client must resolve, `None` for IP literals.
    fn name(&self) -> Option<&str> {
        match &self.host {
            Host::Ip(_) => None,
            Host::Name(name) => Some(name),
        }
    }
}

/// Check a webhook URL as written: `https://` to a public host, or
/// `http(s)://` to a loopback host when `allow_loopback`.
pub(crate) fn check_webhook_url(url: &str, allow_loopback: bool) -> Result<WebhookTarget> {
    let url = Url::parse(url).map_err(|e| invalid(&format!("not a URL: {e}")))?;
    let host = parse_host(&url)?;
    let loopback = match &host {
        Host::Ip(ip) => is_loopback(*ip),
        Host::Name(name) => is_loopback_name(&normalized(name)),
    };
    match url.scheme() {
        "https" => {}
        "http" if allow_loopback && loopback => {}
        _ => return Err(invalid("Webhook URL must use HTTPS")),
    }
    match &host {
        Host::Ip(ip) => check_ip(*ip, allow_loopback)?,
        Host::Name(name) => check_name(&normalized(name), allow_loopback)?,
    }
    Ok(WebhookTarget { url, host })
}

/// An HTTP client for `target` that connects only to `addrs`, follows no
/// redirects and uses no proxy.
pub(crate) fn pinned_client(
    target: &WebhookTarget,
    addrs: Vec<SocketAddr>,
) -> Result<reqwest::Client> {
    let builder = reqwest::Client::builder()
        .timeout(DELIVERY_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy();
    let builder = match target.name() {
        Some(name) => builder.dns_resolver(std::sync::Arc::new(PinnedResolver {
            name: name.to_ascii_lowercase(),
            addrs,
        })),
        None => builder,
    };
    Ok(builder.build()?)
}

/// Resolves the one checked name to its checked addresses; every other
/// name fails, so the client can never fall back to a fresh DNS lookup.
struct PinnedResolver {
    name: String,
    addrs: Vec<SocketAddr>,
}

impl Resolve for PinnedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let result = if name.as_str().eq_ignore_ascii_case(&self.name) {
            let addrs: Addrs = Box::new(self.addrs.clone().into_iter());
            Ok(addrs)
        } else {
            Err(format!("{} is not the checked webhook host", name.as_str()).into())
        };
        Box::pin(std::future::ready(result))
    }
}

fn parse_host(url: &Url) -> Result<Host> {
    let host = url.host_str().ok_or_else(|| invalid("URL has no host"))?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    match bare.trim_end_matches('.').parse::<IpAddr>() {
        Ok(ip) => Ok(Host::Ip(ip)),
        Err(_) => Ok(Host::Name(host.to_string())),
    }
}

/// Lower case without the trailing root dot, for suffix checks.
fn normalized(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

fn check_ip(ip: IpAddr, allow_loopback: bool) -> Result<()> {
    if (allow_loopback && is_loopback(ip)) || is_public_ip(ip) {
        return Ok(());
    }
    Err(invalid(&format!("{ip} is not a public address")))
}

fn check_name(name: &str, allow_loopback: bool) -> Result<()> {
    if allow_loopback && is_loopback_name(name) {
        return Ok(());
    }
    let private_suffix = PRIVATE_NAME_SUFFIXES.iter().any(|s| name.ends_with(s));
    // Single-label names (`localhost`, `metadata`, `kubernetes`) resolve
    // through search domains to hosts inside the network.
    if private_suffix || !name.contains('.') {
        return Err(invalid(&format!("{name} is not a public host name")));
    }
    Ok(())
}

fn is_loopback_name(name: &str) -> bool {
    name == "localhost" || name.ends_with(".localhost")
}

fn is_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

/// Whether `ip` is a public unicast address a webhook may reach. IPv6
/// forms that embed an IPv4 address (mapped, NAT64, 6to4) are judged by
/// the embedded address.
pub(crate) fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => match embedded_v4(v6) {
            Some(v4) => is_public_v4(v4),
            None => !FORBIDDEN_V6.iter().any(|(net, len)| in_v6(v6, *net, *len)),
        },
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    !FORBIDDEN_V4
        .iter()
        .any(|(net, len)| in_v4(ip, Ipv4Addr::from(*net), *len))
}

/// The IPv4 address inside an IPv4-mapped, NAT64 (`64:ff9b::/96`) or 6to4
/// (`2002::/16`) address.
fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return Some(v4);
    }
    let bits = u128::from(ip);
    let nat64 = Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, 0, 0);
    if in_v6(ip, nat64, 96) {
        return Some(Ipv4Addr::from((bits & 0xffff_ffff) as u32));
    }
    if ip.segments()[0] == 0x2002 {
        return Some(Ipv4Addr::from(((bits >> 80) & 0xffff_ffff) as u32));
    }
    None
}

fn in_v4(ip: Ipv4Addr, net: Ipv4Addr, len: u8) -> bool {
    let mask = u32::MAX.checked_shl(32 - u32::from(len)).unwrap_or(0);
    u32::from(ip) & mask == u32::from(net) & mask
}

fn in_v6(ip: Ipv6Addr, net: Ipv6Addr, len: u8) -> bool {
    let mask = u128::MAX.checked_shl(128 - u32::from(len)).unwrap_or(0);
    u128::from(ip) & mask == u128::from(net) & mask
}

fn invalid(reason: &str) -> Error {
    Error::InvalidWebhookUrl(reason.to_string())
}

#[cfg(test)]
#[path = "webhook_target_tests.rs"]
mod tests;
