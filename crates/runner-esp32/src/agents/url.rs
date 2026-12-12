use alloc::format;
use alloc::string::String;

const SCHEME: &str = "ws://";
const DEFAULT_PORT: u16 = 80;

#[derive(Debug, Clone, PartialEq)]
pub struct PeerUrl {
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl PeerUrl {
    pub fn parse(url: &str) -> Result<Self, String> {
        let rest = url
            .strip_prefix(SCHEME)
            .ok_or_else(|| format!("{url}: the chip reaches agents only at ws:// URLs"))?;
        let (authority, path) = rest.find('/').map_or((rest, "/"), |at| rest.split_at(at));
        let (host, port) = host_and_port(authority).ok_or_else(|| format!("{url}: bad port"))?;
        if host.is_empty() {
            return Err(format!("{url}: no host"));
        }
        Ok(Self {
            host: host.into(),
            port,
            path: path.into(),
        })
    }
}

fn host_and_port(authority: &str) -> Option<(&str, u16)> {
    match authority.split_once(':') {
        Some((host, port)) => Some((host, port.parse().ok()?)),
        None => Some((authority, DEFAULT_PORT)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(host: &str, port: u16, path: &str) -> PeerUrl {
        PeerUrl {
            host: host.into(),
            port,
            path: path.into(),
        }
    }

    #[test]
    fn a_url_gives_its_host_port_and_path() {
        assert_eq!(
            PeerUrl::parse("ws://10.0.0.2:7800/ws"),
            Ok(url("10.0.0.2", 7800, "/ws"))
        );
    }

    #[test]
    fn the_port_defaults_to_80_and_the_path_to_the_root() {
        assert_eq!(PeerUrl::parse("ws://pi"), Ok(url("pi", 80, "/")));
    }

    #[test]
    fn only_ws_urls_are_taken() {
        assert_eq!(
            PeerUrl::parse("wss://pi/ws"),
            Err("wss://pi/ws: the chip reaches agents only at ws:// URLs".into())
        );
    }

    #[test]
    fn a_port_that_is_not_a_number_is_refused() {
        assert_eq!(
            PeerUrl::parse("ws://pi:http/ws"),
            Err("ws://pi:http/ws: bad port".into())
        );
    }

    #[test]
    fn a_url_without_a_host_is_refused() {
        assert_eq!(
            PeerUrl::parse("ws://:80/ws"),
            Err("ws://:80/ws: no host".into())
        );
    }
}
