/*
 *  SRP - Secure Reverse Proxy
 *  Copyright (C) 2026  SRP Team
 *
 *  This program is free software: you can redistribute it and/or modify
 *  it under the terms of the GNU Affero General Public License as
 *  published by the Free Software Foundation, either version 3 of the
 *  License, or (at your option) any later version.
 *
 *  This program is distributed in the hope that it will be useful,
 *  but WITHOUT ANY WARRANTY; without even the implied warranty of
 *  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 *  GNU Affero General Public License for more details.
 *
 *  You should have received a copy of the GNU Affero General Public License
 *  along with this program.  If not, see <https://www.gnu.org/licenses/>.
 */

//! Config files of gateway and proxy (TOML).
//!
//! See `examples/` for complete files. Every file there is parsed by the
//! unit tests below, so the examples cannot silently go stale.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    num::NonZeroU32,
    path::{Path, PathBuf},
};

use log::LevelFilter;
use serde::{Deserialize, Deserializer, de::DeserializeOwned, de::Error as _};
use thiserror::Error;

use crate::{
    protocol::{Protocol, ProxyConfigRequest},
    server_name::ServerName,
};

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("cannot read config file {path:?}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("invalid config file {path:?}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
}

/// Read and parse a TOML config file.
pub fn load<T: DeserializeOwned>(path: impl AsRef<Path>) -> Result<T, ConfigError> {
    let path = path.as_ref();
    let content = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_owned(),
        source,
    })?;
    toml::from_str(&content).map_err(|source| ConfigError::Parse {
        path: path.to_owned(),
        source,
    })
}

/// Config file of `srp_gateway`.
#[derive(Deserialize, Debug)]
pub struct GatewayConfig {
    pub gateway: GatewaySettings,
    pub logging: Option<LoggingSettings>,
    pub healthchecks: Option<HealthchecksSettings>,
    pub syslog: Option<SyslogSettings>,
}

/// The `[gateway]` section.
#[derive(Deserialize, Debug)]
pub struct GatewaySettings {
    pub bind_addr: Ipv4Addr,
    pub bind_port: u16,
    /// Path of the gateway's private key (PEM, PKCS#8).
    pub private_key: PathBuf,
    /// Proxy name → path of the proxy's public key (PEM).
    pub pubkeys: HashMap<String, PathBuf>,
    /// Proxy name → ports it may expose. A proxy without an entry may expose
    /// any port.
    #[serde(default)]
    pub allowed_ports: HashMap<String, Vec<u16>>,
    /// Proxy name → server names it may use on shared ports. A proxy without
    /// an entry may use any name.
    #[serde(default)]
    pub allowed_server_names: HashMap<String, Vec<ServerName>>,
    /// Simultaneous TCP connections per client address; 0 means no limit.
    pub max_connections_per_client: Option<usize>,
}

impl GatewaySettings {
    /// Where the gateway listens for proxies.
    pub fn bind_socket(&self) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(self.bind_addr), self.bind_port)
    }
}

/// Config file of `srp_proxy`.
#[derive(Deserialize, Debug)]
pub struct ProxyConfig {
    pub proxy: ProxySettings,
    pub logging: Option<LoggingSettings>,
    pub healthchecks: Option<HealthchecksSettings>,
    pub syslog: Option<SyslogSettings>,
}

/// The `[proxy]` section.
#[derive(Deserialize, Debug)]
pub struct ProxySettings {
    pub name: String,
    pub gateway_addr: Ipv4Addr,
    pub gateway_port: u16,
    /// Path of the gateway's public key (PEM). No other gateway is trusted.
    pub gateway_pubkey: PathBuf,
    // TODO(TD-6): Docker containers are often addressed by name, not by IP.
    pub app_addr: Ipv4Addr,
    pub app_port: u16,
    pub expose_addr: Ipv4Addr,
    pub expose_port: u16,
    pub protocol: Protocol,
    /// Share `expose_port` with other proxies and only receive the TLS
    /// clients that ask for one of these names. Empty: the whole port.
    #[serde(default, deserialize_with = "at_least_one")]
    pub server_names: Vec<ServerName>,
    /// Path of the proxy's private key (PEM, PKCS#8).
    pub private_key: PathBuf,
}

impl ProxySettings {
    pub fn gateway_socket(&self) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(self.gateway_addr), self.gateway_port)
    }

    pub fn app_socket(&self) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(self.app_addr), self.app_port)
    }

    /// What the proxy asks the gateway to expose.
    pub fn config_request(&self) -> ProxyConfigRequest {
        ProxyConfigRequest {
            expose_addr: self.expose_addr,
            expose_port: self.expose_port,
            protocol: self.protocol,
            server_names: self.server_names.clone(),
        }
    }
}

/// `server_names = []` probably means "no clients". Without this check it
/// would mean the opposite: the whole port.
fn at_least_one<'de, D>(deserializer: D) -> Result<Vec<ServerName>, D::Error>
where
    D: Deserializer<'de>,
{
    let names = Vec::deserialize(deserializer)?;
    if names.is_empty() {
        return Err(D::Error::custom(
            "server_names must not be empty (remove it to expose the whole port)",
        ));
    }
    Ok(names)
}

/// The optional `[logging]` section: additional logging to a file.
#[derive(Deserialize, Debug)]
pub struct LoggingSettings {
    pub log_file: PathBuf,
    pub log_level: Option<LevelFilter>,
}

/// The optional `[healthchecks]` section (healthchecks.io compatible).
#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HealthchecksSettings {
    pub url: String,
    /// Heartbeat interval in seconds.
    pub interval: Option<u64>,
}

/// The optional `[syslog]` section: events about forwarded traffic, see
/// [`crate::syslog`].
#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SyslogSettings {
    pub server: SocketAddr,
    #[serde(default)]
    pub transport: SyslogTransport,
    #[serde(default)]
    pub facility: SyslogFacility,
    /// Send an event for every finished client connection or UDP session.
    #[serde(default = "default_flows")]
    pub flows: bool,
    /// Seconds between two traffic summaries per tunnel; 0 turns them off.
    #[serde(default = "default_summary_interval")]
    pub summary_interval: u64,
    /// Limit for each kind of event, see [`crate::syslog`].
    #[serde(default = "default_max_messages_per_minute")]
    pub max_messages_per_minute: NonZeroU32,
}

fn default_flows() -> bool {
    true
}

fn default_summary_interval() -> u64 {
    300
}

fn default_max_messages_per_minute() -> NonZeroU32 {
    const { NonZeroU32::new(300).unwrap() }
}

#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SyslogTransport {
    /// RFC 5426: one message per datagram.
    #[default]
    Udp,
    /// RFC 6587 with octet counting.
    Tcp,
}

/// Syslog facility: the category under which the server files the events.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SyslogFacility {
    User = 1,
    #[default]
    Daemon = 3,
    Auth = 4,
    AuthPriv = 10,
    Local0 = 16,
    Local1,
    Local2,
    Local3,
    Local4,
    Local5,
    Local6,
    Local7,
}

impl SyslogFacility {
    /// Numerical code (RFC 5424, table 1).
    pub fn code(self) -> u8 {
        self as u8
    }
}

/// Use the `[healthchecks]` section, or else the `HEALTHCHECKS_URL`
/// environment variable. Trailing slashes are removed from the URL.
pub fn resolve_healthchecks(
    from_file: Option<HealthchecksSettings>,
) -> Option<HealthchecksSettings> {
    resolve_healthchecks_with(from_file, std::env::var("HEALTHCHECKS_URL").ok())
}

fn resolve_healthchecks_with(
    from_file: Option<HealthchecksSettings>,
    from_env: Option<String>,
) -> Option<HealthchecksSettings> {
    let config = from_file.or_else(|| {
        from_env
            .filter(|url| !url.trim().is_empty())
            .map(|url| HealthchecksSettings {
                url,
                interval: None,
            })
    })?;

    Some(HealthchecksSettings {
        url: config.url.trim().trim_end_matches('/').to_owned(),
        interval: config.interval,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_file(path: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(path)
    }

    #[test]
    fn example_gateway_configs_parse() {
        for file in [
            "examples/tcp/gateway.toml",
            "examples/udp/gateway.toml",
            "examples/sni/gateway.toml",
            "examples/logging/gateway.toml",
            "examples/syslog/gateway.toml",
            "testing/gateway.toml",
            "deploy/docker/gateway/gateway.toml",
        ] {
            let config: GatewayConfig =
                load(repo_file(file)).unwrap_or_else(|e| panic!("{file}: {e:?}"));
            assert!(!config.gateway.pubkeys.is_empty(), "{file}: no pubkeys");
        }
    }

    #[test]
    fn example_proxy_configs_parse() {
        for file in [
            "examples/tcp/proxy.toml",
            "examples/udp/proxy.toml",
            "examples/sni/proxy-app.toml",
            "examples/sni/proxy-www.toml",
            "examples/syslog/proxy.toml",
            "testing/proxy.toml",
            "testing/proxy-tls-app.toml",
            "testing/proxy-tls-www.toml",
            "testing/proxy-udp.toml",
            "testing/proxy-wireguard.toml",
            "deploy/docker/proxy/proxy.toml",
        ] {
            let _: ProxyConfig = load(repo_file(file)).unwrap_or_else(|e| panic!("{file}: {e:?}"));
        }
    }

    #[test]
    fn proxy_settings_derive_addresses_and_request() {
        let config: ProxyConfig = load(repo_file("examples/udp/proxy.toml")).unwrap();
        let proxy = config.proxy;
        assert_eq!(proxy.gateway_socket(), "127.0.0.1:7000".parse().unwrap());
        assert_eq!(proxy.app_socket(), "127.0.0.1:5201".parse().unwrap());
        assert_eq!(
            proxy.config_request(),
            ProxyConfigRequest {
                expose_addr: Ipv4Addr::LOCALHOST,
                expose_port: 8080,
                protocol: Protocol::Udp,
                server_names: vec![],
            }
        );
    }

    #[test]
    fn missing_file_is_a_read_error() {
        let err = load::<GatewayConfig>("/does/not/exist.toml").unwrap_err();
        assert!(matches!(err, ConfigError::Read { .. }));
    }

    #[test]
    fn non_string_pubkey_is_a_parse_error() {
        // Used to panic in the gateway at authentication time.
        let err = toml::from_str::<GatewayConfig>(
            "[gateway]\nbind_addr = \"127.0.0.1\"\nbind_port = 7000\nprivate_key = \"k\"\n[gateway.pubkeys]\nx = 1\n",
        )
        .unwrap_err();
        assert!(err.message().contains("invalid type"), "{err}");
    }

    #[test]
    fn allowed_ports_are_optional() {
        const REQUIRED: &str = "[gateway]\nbind_addr = \"127.0.0.1\"\nbind_port = 7000\n\
            private_key = \"k\"\n[gateway.pubkeys]\nweb = \"web.pub.pem\"\n";
        let without: GatewayConfig = toml::from_str(REQUIRED).unwrap();
        assert!(without.gateway.allowed_ports.is_empty());

        let with: GatewayConfig = toml::from_str(&format!(
            "{REQUIRED}[gateway.allowed_ports]\nweb = [80, 443]\n"
        ))
        .unwrap();
        assert_eq!(with.gateway.allowed_ports["web"], [80, 443]);
    }

    #[test]
    fn server_names_are_validated() {
        let example = std::fs::read_to_string(repo_file("examples/sni/proxy-app.toml")).unwrap();
        let config: ProxyConfig = toml::from_str(&example).unwrap();
        assert_eq!(
            config.proxy.config_request().server_names,
            ["app.localhost".parse().unwrap()]
        );

        for (value, reason) in [
            ("[]", "must not be empty"),
            (r#"["https://app.localhost"]"#, "invalid server name"),
        ] {
            let broken = example.replace(r#"["app.localhost"]"#, value);
            let err = toml::from_str::<ProxyConfig>(&broken).unwrap_err();
            assert!(err.message().contains(reason), "{err}");
        }
    }

    #[test]
    fn syslog_needs_only_a_server() {
        let minimal: SyslogSettings = toml::from_str("server = \"192.0.2.5:514\"").unwrap();
        assert_eq!(
            minimal,
            SyslogSettings {
                server: "192.0.2.5:514".parse().unwrap(),
                transport: SyslogTransport::Udp,
                facility: SyslogFacility::Daemon,
                flows: true,
                summary_interval: 300,
                max_messages_per_minute: NonZeroU32::new(300).unwrap(),
            }
        );
    }

    #[test]
    fn invalid_syslog_settings_are_rejected() {
        for wrong in [
            "transport = \"tls\"",
            "facility = \"local8\"",
            "max_messages_per_minute = 0",
        ] {
            let config = format!("server = \"192.0.2.5:514\"\n{wrong}");
            assert!(
                toml::from_str::<SyslogSettings>(&config).is_err(),
                "{wrong}"
            );
        }
        assert!(toml::from_str::<SyslogSettings>("server = \"192.0.2.5\"").is_err());
    }

    #[test]
    fn syslog_facilities_have_the_codes_of_the_rfc() {
        assert_eq!(SyslogFacility::Daemon.code(), 3);
        assert_eq!(SyslogFacility::AuthPriv.code(), 10);
        assert_eq!(SyslogFacility::Local0.code(), 16);
        assert_eq!(SyslogFacility::Local7.code(), 23);
    }

    #[test]
    fn healthchecks_from_file_win_over_env() {
        let file = HealthchecksSettings {
            url: " https://hc/uuid/ ".into(),
            interval: Some(5),
        };
        assert_eq!(
            resolve_healthchecks_with(Some(file), Some("https://env".into())),
            Some(HealthchecksSettings {
                url: "https://hc/uuid".into(),
                interval: Some(5),
            })
        );
    }

    #[test]
    fn healthchecks_fall_back_to_env() {
        assert_eq!(
            resolve_healthchecks_with(None, Some("https://env/uuid/".into())),
            Some(HealthchecksSettings {
                url: "https://env/uuid".into(),
                interval: None,
            })
        );
        assert_eq!(resolve_healthchecks_with(None, Some("  ".into())), None);
        assert_eq!(resolve_healthchecks_with(None, None), None);
    }
}
