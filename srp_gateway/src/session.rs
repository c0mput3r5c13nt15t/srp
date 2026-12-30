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

//! The session of one proxy, from the incoming connection to the end of its
//! tunnel.

use std::time::Duration;

use log::{error, info, warn};
use quinn::{Connection, Incoming, VarInt};
use shared::{
    service::error_chain,
    syslog::Syslog,
    traffic::{TunnelInfo, TunnelMonitor},
};
use tokio::{sync::OwnedSemaphorePermit, time::timeout};
use tokio_util::sync::CancellationToken;

use crate::{
    auth::KeyStore,
    exposure::{ExposedPort, ExposureRules},
    forward_tcp::forward_tcp,
    forward_udp::forward_udp,
    handshake::{AcceptedProxy, HandshakeError, handshake},
};

/// QUIC application close codes used by the gateway.
const CLOSE_SHUTDOWN: VarInt = VarInt::from_u32(0);
const CLOSE_HANDSHAKE_FAILED: VarInt = VarInt::from_u32(1);

/// What all sessions of a gateway share.
pub(crate) struct SessionContext {
    pub keys: KeyStore,
    pub exposure: ExposureRules,
    pub handshake_timeout: Duration,
    pub syslog: Syslog,
}

/// Serve one proxy: handshake, then forward traffic until the tunnel closes
/// or `shutdown` is cancelled. `pending` is released after the handshake.
pub(crate) async fn serve_proxy(
    incoming: Incoming,
    context: &SessionContext,
    pending: OwnedSemaphorePermit,
    shutdown: CancellationToken,
) {
    let connection = tokio::select! {
        _ = shutdown.cancelled() => return,
        connection = incoming => match connection {
            Ok(connection) => connection,
            Err(e) => {
                warn!("incoming connection failed: {e}");
                return;
            }
        },
    };
    let peer = connection.remote_address();
    info!("connection from {peer}");

    // SEC-4: a peer that never completes the handshake must not hold the
    // connection forever. BUG-5: nor may it delay shutdown.
    let limit = context.handshake_timeout;
    let handshake = tokio::select! {
        _ = shutdown.cancelled() => {
            connection.close(CLOSE_SHUTDOWN, b"gateway shutting down");
            return;
        }
        result = timeout(limit, handshake(&connection, &context.keys, &context.exposure)) => {
            result.unwrap_or(Err(HandshakeError::Timeout(limit)))
        }
    };
    match handshake {
        Ok(proxy) => {
            drop(pending);
            forward(connection, proxy, context.syslog.clone(), shutdown).await;
        }
        Err(e) => {
            warn!("handshake with {peer} failed: {}", error_chain(&e));
            e.report(peer, &context.syslog);
            connection.close(CLOSE_HANDSHAKE_FAILED, b"handshake failed");
        }
    }
}

/// Forward traffic between the exposed port and the tunnel, and report it.
async fn forward(
    connection: Connection,
    proxy: AcceptedProxy,
    syslog: Syslog,
    shutdown: CancellationToken,
) {
    let monitor = TunnelMonitor::start(
        syslog,
        TunnelInfo {
            proxy: &proxy.name,
            peer: connection.remote_address(),
            protocol: proxy.request.protocol,
            exposed: proxy.request.expose_socket(),
            app: None,
        },
    );
    let forwarding = async {
        let connection = connection.clone();
        match proxy.port {
            ExposedPort::Tcp(clients) => forward_tcp(connection, clients, &monitor, shutdown).await,
            ExposedPort::Udp(socket) => forward_udp(connection, socket, &monitor, shutdown).await,
        }
    };
    let result = tokio::select! {
        result = forwarding => result,
        never = monitor.send_summaries() => match never {},
    };
    monitor.finish(&connection);
    if let Err(e) = result {
        error!("forwarding error: {e:#}");
    }
}
