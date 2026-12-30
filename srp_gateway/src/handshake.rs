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

//! The control handshake with one proxy: authentication, then the config
//! request (arc42 chapter 6).

use std::{net::SocketAddr, time::Duration};

use log::info;
use quinn::Connection;
use shared::{
    protocol::{ProtocolError, ProxyConfigRequest},
    quic,
    syslog::{EventKind, Syslog},
};
use thiserror::Error;

use crate::{
    auth::{AuthError, KeyStore, authenticate_proxy},
    exposure::{ExposedPort, ExposureRules, expose_requested_port},
};

/// How long a rejected proxy may take to receive the reason.
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(2);

/// A proxy that has completed the handshake.
pub(crate) struct AcceptedProxy {
    pub name: String,
    pub request: ProxyConfigRequest,
    pub port: ExposedPort,
}

/// Errors in the handshake with a single proxy. They end that proxy's
/// session, not the gateway.
#[derive(Debug, Error)]
pub(crate) enum HandshakeError {
    #[error("connection lost during handshake")]
    Connection(#[from] quinn::ConnectionError),

    #[error("authentication failed")]
    Auth(#[from] AuthError),

    #[error("config request of proxy {proxy:?} failed")]
    Config {
        proxy: String,
        source: ProtocolError,
    },

    #[error(transparent)]
    ChannelBinding(ProtocolError),

    #[error("timed out after {0:?}")]
    Timeout(Duration),
}

impl HandshakeError {
    /// Report the failure to syslog. `reason` is one of a few fixed words, so
    /// that tools such as fail2ban can filter by it.
    pub(crate) fn report(&self, peer: SocketAddr, syslog: &Syslog) {
        let (reason, proxy, detail) = match self {
            Self::Auth(AuthError::Rejected(name)) => ("bad_credentials", Some(name), None),
            Self::Config {
                proxy,
                source: ProtocolError::Rejected(detail),
            } => ("exposure_rejected", Some(proxy), Some(detail)),
            Self::Config { proxy, .. } => ("protocol_error", Some(proxy), None),
            Self::Timeout(_) => ("timeout", None, None),
            Self::Auth(_) | Self::Connection(_) | Self::ChannelBinding(_) => {
                ("protocol_error", None, None)
            }
        };
        syslog.send(EventKind::HandshakeFailed, |f| {
            f.value("peer", peer).value("reason", reason);
            if let Some(proxy) = proxy {
                f.text("proxy", proxy);
            }
            if let Some(detail) = detail {
                f.text("detail", detail);
            }
        });
    }
}

/// Run the control handshake (authentication, then config request) with a
/// freshly connected proxy. On success, the requested port is already bound.
pub(crate) async fn handshake(
    connection: &Connection,
    keys: &KeyStore,
    exposure: &ExposureRules,
) -> Result<AcceptedProxy, HandshakeError> {
    let binding = quic::channel_binding(connection).map_err(HandshakeError::ChannelBinding)?;
    let (mut send, mut recv) = connection.accept_bi().await?;
    let auth = authenticate_proxy(&mut recv, &mut send, keys, &binding).await;
    if auth.is_err() {
        deliver(send).await;
    }
    let name = auth?;
    info!(
        "proxy {name} at {} authenticated",
        connection.remote_address()
    );

    let (mut send, mut recv) = connection.accept_bi().await?;
    let result = expose_requested_port(&mut recv, &mut send, &name, exposure).await;
    if result.is_err() {
        deliver(send).await;
    }
    match result {
        Ok((request, port)) => Ok(AcceptedProxy {
            name,
            request,
            port,
        }),
        Err(source) => Err(HandshakeError::Config {
            proxy: name,
            source,
        }),
    }
}

/// Wait (briefly) until the proxy has received everything sent on `send`.
///
/// Used before closing the connection after a rejection: closing right away
/// discards data still in flight, and the proxy never learns why it was
/// rejected (BUG-13).
async fn deliver(send: quinn::SendStream) {
    let _ = tokio::time::timeout(DELIVERY_TIMEOUT, send.stopped()).await;
}
