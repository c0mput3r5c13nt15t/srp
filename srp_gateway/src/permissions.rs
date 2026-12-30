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

//! What the gateway's operator allows each proxy to expose (SEC-5).

use std::collections::HashMap;

use shared::{protocol::ProxyConfigRequest, server_name::ServerName};
use thiserror::Error;

/// Proxy name → ports the proxy may expose.
pub type AllowedPorts = HashMap<String, Vec<u16>>;

/// Proxy name → server names the proxy may use on shared ports.
pub type AllowedServerNames = HashMap<String, Vec<ServerName>>;

#[derive(Default)]
pub(crate) struct Permissions {
    pub ports: AllowedPorts,
    pub server_names: AllowedServerNames,
}

/// The reasons are sent to the (authenticated) proxy.
#[derive(Debug, Error, PartialEq, Eq)]
pub(crate) enum Denied {
    #[error("the port is not in allowed_ports for this proxy")]
    Port,

    #[error("this proxy must set server_names, because it has an entry in allowed_server_names")]
    WholePort,

    #[error("the server name {0} is not in allowed_server_names for this proxy")]
    ServerName(ServerName),
}

impl Permissions {
    /// Check the request of the authenticated proxy `name`. Limits only
    /// apply to proxies that have an entry.
    pub(crate) fn check(&self, name: &str, request: &ProxyConfigRequest) -> Result<(), Denied> {
        if let Some(ports) = self.ports.get(name)
            && !ports.contains(&request.expose_port)
        {
            return Err(Denied::Port);
        }
        if let Some(allowed) = self.server_names.get(name) {
            // Otherwise the proxy could take the port with all its names.
            if request.server_names.is_empty() {
                return Err(Denied::WholePort);
            }
            let denied = request
                .server_names
                .iter()
                .find(|name| !allowed.iter().any(|allowed| allowed.covers(name)));
            if let Some(denied) = denied {
                return Err(Denied::ServerName(denied.clone()));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::protocol::Protocol;
    use std::net::Ipv4Addr;

    fn request(port: u16, names: &[&str]) -> ProxyConfigRequest {
        ProxyConfigRequest {
            expose_addr: Ipv4Addr::LOCALHOST,
            expose_port: port,
            protocol: Protocol::Tcp,
            server_names: names.iter().map(|name| name.parse().unwrap()).collect(),
        }
    }

    fn permissions() -> Permissions {
        Permissions {
            ports: [("web".to_owned(), vec![443])].into(),
            server_names: [(
                "web".to_owned(),
                vec![
                    "example.com".parse().unwrap(),
                    "*.example.com".parse().unwrap(),
                ],
            )]
            .into(),
        }
    }

    #[test]
    fn a_proxy_without_an_entry_is_not_limited() {
        let permissions = permissions();
        assert_eq!(permissions.check("other", &request(80, &[])), Ok(()));
        assert_eq!(
            permissions.check("other", &request(443, &["evil.com"])),
            Ok(())
        );
    }

    #[test]
    fn a_proxy_with_an_entry_may_only_use_its_names() {
        let permissions = permissions();
        for allowed in [
            &["example.com"][..],
            &["app.example.com", "example.com"],
            &["*.example.com"],
        ] {
            assert_eq!(permissions.check("web", &request(443, allowed)), Ok(()));
        }
        for denied in ["a.b.example.com", "example.org", "*.com"] {
            assert_eq!(
                permissions.check("web", &request(443, &["example.com", denied])),
                Err(Denied::ServerName(denied.parse().unwrap()))
            );
        }
    }

    #[test]
    fn a_proxy_with_an_entry_may_not_take_the_whole_port() {
        assert_eq!(
            permissions().check("web", &request(443, &[])),
            Err(Denied::WholePort)
        );
    }

    #[test]
    fn server_names_do_not_lift_the_port_limit() {
        assert_eq!(
            permissions().check("web", &request(80, &["example.com"])),
            Err(Denied::Port)
        );
    }
}
