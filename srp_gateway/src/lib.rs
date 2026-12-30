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

//! `srp_gateway`: the public relay. Accepts proxies over QUIC, authenticates
//! them and exposes the port each proxy asks for (arc42 chapter 5).

use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use log::{debug, info};
use quinn::Endpoint;
use shared::{syslog::Syslog, tasks};
use thiserror::Error;
use tokio::{sync::Semaphore, task::JoinSet};
use tokio_util::sync::CancellationToken;

mod auth;
mod client_hello;
mod connection_limit;
mod endpoint;
mod exposure;
mod forward_tcp;
mod forward_udp;
mod handshake;
mod permissions;
mod session;
mod shared_port;

pub use auth::{AuthError, KeyError};
pub use permissions::{AllowedPorts, AllowedServerNames};

use auth::KeyStore;
use connection_limit::ConnectionLimit;
use endpoint::make_gateway_endpoint;
use exposure::ExposureRules;
use permissions::Permissions;
use session::{SessionContext, serve_proxy};
use shared_port::SharedPorts;

/// Proxy name → path of the proxy's public key.
pub type PublicKeys = HashMap<String, PathBuf>;

/// Errors that stop the gateway as a whole.
#[derive(Debug, Error)]
pub enum GatewayError {
    #[error("cannot read private key file {path:?}")]
    ReadPrivateKey {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("invalid private key in {path:?} (expected Ed25519, PKCS#8 PEM)")]
    InvalidPrivateKey {
        path: PathBuf,
        source: ed25519_dalek::pkcs8::Error,
    },

    #[error("failed to generate self-signed certificate")]
    Certificate(#[from] rcgen::Error),

    #[error("invalid TLS configuration")]
    Tls(#[from] rustls::Error),

    #[error("cannot bind QUIC endpoint")]
    Bind(#[source] std::io::Error),

    #[error("cannot determine local address of QUIC endpoint")]
    LocalAddr(#[source] std::io::Error),

    #[error("allowed_ports names the proxy {0:?}, which is not in pubkeys")]
    AllowedPortsForUnknownProxy(String),

    #[error("allowed_server_names names the proxy {0:?}, which is not in pubkeys")]
    AllowedServerNamesForUnknownProxy(String),

    #[error("cannot load proxy public keys")]
    Keys(#[from] KeyError),
}

/// A bound gateway that is ready to accept proxies.
///
/// Binding and running are separate steps so that callers (e.g. tests) can
/// bind to port 0 and query the actual address with [`Gateway::local_addr`].
pub struct Gateway {
    endpoint: Endpoint,
    keys: KeyStore,
    permissions: Permissions,
    handshake_timeout: Duration,
    /// One permit per connection that has not completed its handshake.
    pending_handshakes: Arc<Semaphore>,
    max_connections_per_client: usize,
    syslog: Syslog,
}

/// How long a connected proxy may take to authenticate and send its config
/// request (SEC-4).
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// How many connections may be in the handshake at the same time. Further
/// ones are refused, so strangers cannot use up the gateway's memory (SEC-4).
pub const DEFAULT_MAX_PENDING_HANDSHAKES: usize = 256;

/// How many TCP connections one client address may have open at the same time,
/// so that one client cannot use up the gateway's memory (SEC-12).
pub const DEFAULT_MAX_CONNECTIONS_PER_CLIENT: usize = 128;

impl Gateway {
    /// Load the gateway's private key and the proxies' public keys, and bind
    /// the QUIC endpoint the proxies connect to.
    pub fn bind(
        bind_addr: SocketAddr,
        private_key: &Path,
        pubkeys: PublicKeys,
    ) -> Result<Self, GatewayError> {
        let keys = KeyStore::load(&pubkeys)?;
        let endpoint = make_gateway_endpoint(bind_addr, private_key)?;
        Ok(Self {
            endpoint,
            keys,
            permissions: Permissions::default(),
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            pending_handshakes: Arc::new(Semaphore::new(DEFAULT_MAX_PENDING_HANDSHAKES)),
            max_connections_per_client: DEFAULT_MAX_CONNECTIONS_PER_CLIENT,
            syslog: Syslog::default(),
        })
    }

    /// Limit which ports the named proxies may expose (SEC-5). Proxies that
    /// are not named may expose any port.
    ///
    /// Fails for names without a public key: a typo would otherwise leave
    /// the proxy without a limit.
    pub fn with_allowed_ports(mut self, allowed: AllowedPorts) -> Result<Self, GatewayError> {
        if let Some(name) = allowed.keys().find(|name| !self.keys.contains(name)) {
            return Err(GatewayError::AllowedPortsForUnknownProxy(name.clone()));
        }
        self.permissions.ports = allowed;
        Ok(self)
    }

    /// Limit which server names the named proxies may use on shared ports
    /// (SEC-5). They can then no longer expose a whole port. Proxies that are
    /// not named may use any name.
    ///
    /// Fails for names without a public key, like
    /// [`Gateway::with_allowed_ports`].
    pub fn with_allowed_server_names(
        mut self,
        allowed: AllowedServerNames,
    ) -> Result<Self, GatewayError> {
        if let Some(name) = allowed.keys().find(|name| !self.keys.contains(name)) {
            return Err(GatewayError::AllowedServerNamesForUnknownProxy(
                name.clone(),
            ));
        }
        self.permissions.server_names = allowed;
        Ok(self)
    }

    /// Change the limit of simultaneous handshakes (default
    /// [`DEFAULT_MAX_PENDING_HANDSHAKES`]).
    pub fn with_max_pending_handshakes(mut self, max: usize) -> Self {
        self.pending_handshakes = Arc::new(Semaphore::new(max));
        self
    }

    /// Change the limit of simultaneous TCP connections per client address
    /// (default [`DEFAULT_MAX_CONNECTIONS_PER_CLIENT`]); 0 means no limit.
    pub fn with_max_connections_per_client(mut self, max: usize) -> Self {
        self.max_connections_per_client = max;
        self
    }

    /// Change the handshake timeout (default [`DEFAULT_HANDSHAKE_TIMEOUT`]).
    pub fn with_handshake_timeout(mut self, timeout: Duration) -> Self {
        self.handshake_timeout = timeout;
        self
    }

    /// Send events about tunnels and their traffic to `syslog`.
    pub fn with_syslog(mut self, syslog: Syslog) -> Self {
        self.syslog = syslog;
        self
    }

    /// The address the QUIC endpoint is bound to.
    pub fn local_addr(&self) -> Result<SocketAddr, GatewayError> {
        self.endpoint.local_addr().map_err(GatewayError::LocalAddr)
    }

    /// Accept and serve proxies until `shutdown` is cancelled.
    pub async fn run(self, shutdown: CancellationToken) -> Result<(), GatewayError> {
        info!("listening for proxies on {}/quic", self.local_addr()?);

        let connection_limit = Arc::new(ConnectionLimit::new(self.max_connections_per_client));
        let context = Arc::new(SessionContext {
            keys: self.keys,
            exposure: ExposureRules {
                permissions: self.permissions,
                shared_ports: SharedPorts::new(Arc::clone(&connection_limit)),
                connection_limit,
            },
            handshake_timeout: self.handshake_timeout,
            syslog: self.syslog,
        });
        let mut tasks = JoinSet::new();
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    info!("shutdown received");
                    break;
                }

                incoming = self.endpoint.accept() => {
                    let Some(incoming) = incoming else {
                        break;
                    };
                    let Ok(pending) = Arc::clone(&self.pending_handshakes).try_acquire_owned()
                    else {
                        debug!("too many pending handshakes, refusing {}", incoming.remote_address());
                        incoming.refuse();
                        continue;
                    };
                    let context = Arc::clone(&context);
                    let shutdown = shutdown.clone();
                    tasks.spawn(async move {
                        serve_proxy(incoming, &context, pending, shutdown).await;
                    });
                }

                // Reap finished sessions, including failed handshakes (BUG-15).
                Some(result) = tasks.join_next() => tasks::log_panic(result),
            }
        }

        tasks::drain(tasks).await;
        self.endpoint.wait_idle().await;
        Ok(())
    }
}
