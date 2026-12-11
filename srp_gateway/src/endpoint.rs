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

//! The QUIC endpoint the proxies connect to.

use quinn::{Endpoint, ServerConfig, TransportConfig};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use std::time::Duration;
use std::{net::SocketAddr, sync::Arc};

use crate::GatewayError;

const QUIC_KEEP_ALIVE_INTERVAL_SEC: Duration = Duration::from_secs(10);
const QUIC_DATAGRAM_BUFFER_BYTES: usize = 1_048_576;

pub(crate) fn make_gateway_endpoint(
    bind_addr: SocketAddr,
) -> Result<(Endpoint, CertificateDer<'static>), GatewayError> {
    let (server_config, server_cert) = configure_gateway()?;
    let endpoint = Endpoint::server(server_config, bind_addr).map_err(GatewayError::Bind)?;
    Ok((endpoint, server_cert))
}

fn configure_gateway() -> Result<(ServerConfig, CertificateDer<'static>), GatewayError> {
    // TODO(SEC-2): a new self-signed certificate on every start means the
    // proxy cannot pin it.
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
    let cert_der = CertificateDer::from(cert.cert);
    let priv_key = PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());

    let mut transport = TransportConfig::default();
    transport.max_concurrent_uni_streams(0_u8.into());
    transport.keep_alive_interval(Some(QUIC_KEEP_ALIVE_INTERVAL_SEC));
    transport.datagram_receive_buffer_size(Some(QUIC_DATAGRAM_BUFFER_BYTES));
    transport.datagram_send_buffer_size(QUIC_DATAGRAM_BUFFER_BYTES);

    let mut server_config =
        ServerConfig::with_single_cert(vec![cert_der.clone()], priv_key.into())?;
    server_config.transport_config(Arc::new(transport));

    Ok((server_config, cert_der))
}
