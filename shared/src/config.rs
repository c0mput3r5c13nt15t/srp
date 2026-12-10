use std::fs;
use std::io;

use crate::GatewayConfig;
use crate::{Healthcheck, ProxyConfig};

fn read_file(file_name: &str) -> io::Result<String> {
    let content = fs::read_to_string(file_name)?;
    Ok(content)
}

pub fn parse_gateway_config(file_name: &str) -> GatewayConfig {
    let content = read_file(file_name).expect("Error reading config file");
    toml::from_str(&content).expect("Error parsing config file")
}

// TODO: This is wet code
pub fn parse_proxy_config(file_name: &str) -> ProxyConfig {
    let content = read_file(file_name).expect("Error reading config file");
    toml::from_str(&content).expect("Error parsing config file")
}

pub fn resolve_healthchecks(from_file: Option<Healthcheck>) -> Option<Healthcheck> {
    let config = from_file.or_else(|| {
        std::env::var("HEALTHCHECKS_URL")
            .ok()
            .filter(|url| !url.trim().is_empty())
            .map(|url| Healthcheck {
                url,
                interval: None,
            })
    })?;

    Some(Healthcheck {
        url: config.url.trim().trim_end_matches("/").to_owned(),
        interval: config.interval,
    })
}
