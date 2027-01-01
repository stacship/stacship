//! From where people can open the dashboard: `DASHBOARD_ACCESS` in the settings.
//!
//! - `everyone`: from everywhere, with an account
//! - `203.0.113.7, 2001:db8::/32`: from these addresses and networks, and from the server itself
//! - `local`: only from the server itself, so through a tunnel of SSH
//! - `off`: from nowhere
//!
//! What can't be understood counts as `off`, because a typing mistake mustn't open anything.

use std::net::IpAddr;
use std::sync::Once;

use crate::config::dashboard::Dashboard;

/// The port on the server itself where Caddy answers for a tunnel. `deploy/setup.sh` opens it.
pub const TUNNEL_PORT: u16 = 8002;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    Everyone,
    /// The server itself, and these networks.
    From(Vec<(IpAddr, u8)>),
    Nobody,
}

impl Access {
    /// What the settings say, or what is wrong with them.
    pub fn now() -> Result<Self, String> {
        Self::parse(&laravel::config().section::<Dashboard>().access).map_err(|part| {
            format!(
                "DASHBOARD_ACCESS has “{part}”, which isn't an address. Use `everyone`, `local`, `off`, or addresses and \
                 networks with commas, such as 203.0.113.7,10.0.0.0/8. Then run: stacship-server restart"
            )
        })
    }

    fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "everyone" => return Ok(Self::Everyone),
            "off" => return Ok(Self::Nobody),
            _ => {}
        }
        let networks = text
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty() && !part.eq_ignore_ascii_case("local"))
            .map(|part| network(part).ok_or_else(|| part.to_owned()));

        Ok(Self::From(networks.collect::<Result<_, _>>()?))
    }

    pub fn allows(&self, address: IpAddr) -> bool {
        let address = address.to_canonical();

        match self {
            Self::Everyone => true,
            Self::From(networks) => address.is_loopback() || networks.iter().any(|network| contains(*network, address)),
            Self::Nobody => false,
        }
    }

    /// Whether people need a tunnel, because no address outside is allowed.
    pub fn is_local(&self) -> bool {
        matches!(self, Self::From(networks) if networks.is_empty())
    }
}

/// Whether someone at `address` can open the dashboard.
pub fn is_open_for(address: IpAddr) -> bool {
    static SAID: Once = Once::new();

    match Access::now() {
        Ok(access) => access.allows(address),
        Err(mistake) => {
            // Visitors mustn't fill the log. `server:check` says it again...
            SAID.call_once(|| tracing::error!("Nobody can open the dashboard. {mistake}"));
            false
        }
    }
}

/// How to open `url`, which has the server's own address, when only a tunnel leads to the dashboard.
pub fn through_a_tunnel(url: &str) -> Option<(String, String)> {
    if !Access::now().is_ok_and(|access| access.is_local()) {
        return None;
    }
    let ours = laravel::config().app.url.trim_end_matches('/').to_owned();
    let host = ours.split("://").last().unwrap_or_default().to_owned();
    let tunnel = format!("ssh -N -L {TUNNEL_PORT}:localhost:{TUNNEL_PORT} root@{host}");

    Some((
        tunnel,
        url.replacen(&ours, &format!("http://localhost:{TUNNEL_PORT}"), 1),
    ))
}

fn network(text: &str) -> Option<(IpAddr, u8)> {
    let (address, bits) = match text.split_once('/') {
        Some((address, bits)) => (address, Some(bits)),
        None => (text, None),
    };
    let address: IpAddr = address.parse().ok()?;
    let most = if address.is_ipv4() { 32 } else { 128 };
    let bits = match bits {
        Some(bits) => bits.parse().ok().filter(|bits| *bits <= most)?,
        None => most,
    };

    Some((address, bits))
}

fn contains((network, bits): (IpAddr, u8), address: IpAddr) -> bool {
    let first = |value: u128, size: u32| value.checked_shr(size - u32::from(bits)).unwrap_or_default();

    match (network, address) {
        (IpAddr::V4(network), IpAddr::V4(address)) => {
            first(network.to_bits().into(), 32) == first(address.to_bits().into(), 32)
        }
        (IpAddr::V6(network), IpAddr::V6(address)) => first(network.to_bits(), 128) == first(address.to_bits(), 128),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allows(setting: &str, address: &str) -> bool {
        Access::parse(setting).is_ok_and(|access| access.allows(address.parse().unwrap()))
    }

    #[test]
    fn the_setting_says_who_comes_in() {
        for (setting, inside, outside) in [
            ("everyone", &["203.0.113.7", "2001:db8::1", "127.0.0.1"][..], &[][..]),
            ("", &["203.0.113.7"], &[]),
            ("off", &[], &["203.0.113.7", "127.0.0.1", "::1"]),
            (
                "local",
                &["127.0.0.1", "::1", "::ffff:127.0.0.1"],
                &["203.0.113.7", "10.0.0.1"],
            ),
            (
                "203.0.113.7",
                &["203.0.113.7", "::ffff:203.0.113.7", "127.0.0.1"],
                &["203.0.113.8", "::1:1"],
            ),
            (
                " 203.0.113.0/25 , 2001:db8:1::/48",
                &["203.0.113.127", "2001:db8:1:ffff::1"],
                &["203.0.113.128", "2001:db8:2::1"],
            ),
            ("local, 10.0.0.0/8", &["10.255.0.1", "127.0.0.1"], &["172.16.0.1"]),
            ("0.0.0.0/0", &["203.0.113.7"], &["2001:db8::1"]),
        ] {
            for address in inside {
                assert!(allows(setting, address), "{setting}: {address}");
            }
            for address in outside {
                assert!(!allows(setting, address), "{setting}: {address}");
            }
        }
    }

    #[test]
    fn a_typing_mistake_opens_nothing() {
        for wrong in [
            "evryone",
            "203.0.113",
            "203.0.113.7/33",
            "203.0.113.7/",
            "203.0.113.7; 10.0.0.1",
            "on",
        ] {
            assert!(Access::parse(wrong).is_err(), "{wrong}");
            assert!(!allows(wrong, "127.0.0.1"), "{wrong}");
        }
    }
}
