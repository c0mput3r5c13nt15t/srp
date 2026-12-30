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

//! TLS server names for SNI routing: which clients on a shared port belong
//! to which proxy.

use std::{fmt, net::Ipv4Addr, str::FromStr};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Longest host name DNS allows.
const MAX_NAME_LEN: usize = 253;
const MAX_LABEL_LEN: usize = 63;

/// A host name such as `app.example.com`, or a wildcard such as
/// `*.example.com`. Always valid and in lower case.
///
/// As in certificates, a wildcard stands for exactly one label:
/// `*.example.com` covers `app.example.com`, but neither `example.com` nor
/// `a.b.example.com`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Hash, Debug)]
#[serde(try_from = "String", into = "String")]
pub struct ServerName(String);

#[derive(Debug, Error, PartialEq, Eq)]
#[error(
    "invalid server name {0:?} (expected a host name such as \"app.example.com\" or \"*.example.com\"; write international names in their \"xn--\" form)"
)]
pub struct InvalidServerName(String);

impl ServerName {
    /// Whether every client that asks for `other` is also covered by `self`.
    pub fn covers(&self, other: &ServerName) -> bool {
        self == other || other.wildcard().is_some_and(|wildcard| *self == wildcard)
    }

    /// The wildcard that covers this host name. `None` for wildcards and for
    /// names with a single label.
    pub fn wildcard(&self) -> Option<ServerName> {
        let (first, parent) = self.0.split_once('.')?;
        (first != "*").then(|| Self(format!("*.{parent}")))
    }
}

impl FromStr for ServerName {
    type Err = InvalidServerName;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        let host = name.strip_prefix("*.").unwrap_or(name);
        let valid = name.len() <= MAX_NAME_LEN
            && host.split('.').all(is_valid_label)
            // Clients send no server name when they connect to an IP address.
            && host.parse::<Ipv4Addr>().is_err();
        if valid {
            Ok(Self(name.to_ascii_lowercase()))
        } else {
            Err(InvalidServerName(name.to_owned()))
        }
    }
}

fn is_valid_label(label: &str) -> bool {
    (1..=MAX_LABEL_LEN).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl TryFrom<String> for ServerName {
    type Error = InvalidServerName;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        name.parse()
    }
}

impl From<ServerName> for String {
    fn from(name: ServerName) -> Self {
        name.0
    }
}

impl fmt::Display for ServerName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(name: &str) -> ServerName {
        name.parse().unwrap()
    }

    #[test]
    fn accepts_host_names_and_wildcards_in_any_case() {
        for valid in [
            "localhost",
            "app.example.com",
            "*.example.com",
            "xn--bcher-kva.de",
        ] {
            assert_eq!(name(valid).to_string(), valid);
        }
        assert_eq!(name("App.Example.COM"), name("app.example.com"));
    }

    #[test]
    fn rejects_everything_else() {
        let long_label = format!("{}.com", "a".repeat(64));
        let long_name = ["a"; 128].join(".");
        for invalid in [
            "",
            "*",
            "*.",
            ".example.com",
            "example.com.",
            "a..b",
            "a.*.com",
            "*app.example.com",
            "-app.example.com",
            "app-.example.com",
            "bücher.de",
            "example.com:443",
            "https://example.com",
            "192.168.1.1",
            &long_label,
            &long_name,
        ] {
            assert!(invalid.parse::<ServerName>().is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn a_wildcard_covers_exactly_one_label() {
        let wildcard = name("*.example.com");
        assert!(wildcard.covers(&name("app.example.com")));
        assert!(wildcard.covers(&wildcard));
        for other in [
            "example.com",
            "a.b.example.com",
            "app.example.org",
            "*.b.example.com",
        ] {
            assert!(!wildcard.covers(&name(other)), "{other}");
        }
    }

    #[test]
    fn a_host_name_covers_only_itself() {
        let host = name("app.example.com");
        assert!(host.covers(&host));
        assert!(!host.covers(&name("www.example.com")));
        assert!(!host.covers(&name("*.example.com")));
    }
}
