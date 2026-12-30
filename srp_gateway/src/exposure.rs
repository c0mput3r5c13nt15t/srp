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

//! Opens the port a proxy asks for, if it is allowed and free.

use std::{net::SocketAddr, sync::Arc};

use log::{info, warn};
use shared::protocol::{self, GatewayResponse, Protocol, ProtocolError, ProxyConfigRequest};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::UdpSocket,
};

use crate::{
    connection_limit::{ConnectionLimit, LimitedListener},
    forward_tcp::TcpClients,
    permissions::Permissions,
    shared_port::SharedPorts,
};

/// What decides whether a proxy gets the port it asks for, and how many
/// clients may use it.
pub(crate) struct ExposureRules {
    pub permissions: Permissions,
    pub shared_ports: SharedPorts,
    pub connection_limit: Arc<ConnectionLimit>,
}

/// The port the gateway opened for a proxy.
pub(crate) enum ExposedPort {
    Tcp(TcpClients),
    Udp(UdpSocket),
}

/// Receive the proxy's config request on its second control stream, open
/// the requested port and tell the proxy whether that worked.
///
/// The port is bound *before* the answer is sent, so the answer is always
/// right (BUG-4: a separate "is the port free?" check was racy and only
/// covered TCP on 127.0.0.1).
///
/// `proxy` is the name under which the proxy has authenticated.
pub(crate) async fn expose_requested_port<R, W>(
    recv: &mut R,
    send: &mut W,
    proxy: &str,
    exposure: &ExposureRules,
) -> Result<(ProxyConfigRequest, ExposedPort), ProtocolError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let request: ProxyConfigRequest = protocol::recv_message(recv).await?;
    info!("received config request from proxy: {request:?}");

    let addr = request.expose_socket();
    let protocol = request.protocol;
    let bound = match exposure.permissions.check(proxy, &request) {
        Ok(()) => open_port(addr, request.clone(), exposure).await,
        Err(denied) => Err(denied.to_string()),
    };

    match bound {
        Ok(port) => {
            protocol::send_message(send, &GatewayResponse::success()).await?;
            info!("listening on {addr}/{protocol}");
            Ok((request, port))
        }
        Err(e) => {
            let reason = format!("cannot expose {addr}/{protocol}: {e}");
            warn!("rejecting config request: {reason}");
            protocol::send_message(send, &GatewayResponse::error(&reason)).await?;
            Err(ProtocolError::Rejected(reason))
        }
    }
}

/// Open the requested port, or join the proxies that already share it.
async fn open_port(
    addr: SocketAddr,
    request: ProxyConfigRequest,
    exposure: &ExposureRules,
) -> Result<ExposedPort, String> {
    match (request.protocol, request.server_names) {
        (Protocol::Tcp, names) if names.is_empty() => {
            LimitedListener::bind(addr, Arc::clone(&exposure.connection_limit))
                .await
                .map(|listener| ExposedPort::Tcp(TcpClients::WholePort(listener)))
                .map_err(|e| e.to_string())
        }
        (Protocol::Tcp, names) => exposure
            .shared_ports
            .join(addr, names)
            .await
            .map(|clients| ExposedPort::Tcp(TcpClients::SharedPort(clients)))
            .map_err(|e| e.to_string()),
        (Protocol::Udp, names) if names.is_empty() => UdpSocket::bind(addr)
            .await
            .map(ExposedPort::Udp)
            .map_err(|e| e.to_string()),
        (Protocol::Udp, _) => Err("server_names only work with protocol = \"tcp\"".to_owned()),
    }
}
