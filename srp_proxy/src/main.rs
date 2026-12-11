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

use ed25519_dalek::{SigningKey, pkcs8::DecodePrivateKey};
use log::{LevelFilter, info};
use shared::{
    healthchecks::{self, Ping},
    protocol::ProxyConfigRequest,
};
use srp_proxy::run_proxy;
use std::{
    fs::File,
    io::Read,
    net::{IpAddr, SocketAddr},
    path::Path,
};
use tokio::signal;
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync + 'static>> {
    // Parse Arguments
    let args = shared::Args::parse_args();
    let stdout_logging_level_filter = match shared::logging::stdout_log_level_filter_from_arguments(
        args.quiet,
        args.verbose,
        args.debug,
    ) {
        Ok(level) => level,
        Err(err) => {
            eprintln!("Error: {err}");
            LevelFilter::Warn
        }
    };
    let config = shared::config::parse_proxy_config(&args.config);

    // Enable logging
    if let Some(logging_config) = config.logging {
        shared::logging::init(
            stdout_logging_level_filter,
            Some(Path::new(&logging_config.log_file)),
            logging_config.log_level,
        )
        .unwrap();
    } else {
        shared::logging::init(stdout_logging_level_filter, None, None).unwrap();
    }

    // Setup networking
    let gateway_socket = SocketAddr::new(
        IpAddr::V4(config.proxy.gateway_addr),
        config.proxy.gateway_port,
    );
    let app_socket = SocketAddr::new(IpAddr::V4(config.proxy.app_addr), config.proxy.app_port);
    let config_request = ProxyConfigRequest {
        expose_addr: config.proxy.expose_addr,
        expose_port: config.proxy.expose_port,
        protocol: config.proxy.protocol,
    };

    // Setup healthchecks
    let hc_client = healthchecks::client_build();
    let hc_config = config.healthchecks;

    //
    let shutdown = CancellationToken::new();
    let shutdown_clone = shutdown.clone();

    //Read private key file
    let mut keyfile =
        File::open(config.proxy.private_key).expect("Could not open private key file");
    let mut keyfile_contents = String::new();
    keyfile.read_to_string(&mut keyfile_contents)?;
    let signing_key: SigningKey =
        SigningKey::from_pkcs8_pem(&keyfile_contents).expect("Invalid pem format in proxy keyfile");

    tokio::spawn(async move {
        let _ = signal::ctrl_c().await;
        info!("ctrl+c received");
        shutdown_clone.cancel();
    });

    let heartbeat =
        healthchecks::spawn_heartbeat(hc_client.clone(), hc_config.clone(), shutdown.clone());

    let result = run_proxy(
        gateway_socket,
        app_socket,
        config_request,
        shutdown.clone(),
        signing_key,
        config.proxy.name,
    )
    .await;

    shutdown.cancel();
    let _ = heartbeat.await;

    match &result {
        Ok(()) => {
            healthchecks::ping(
                &hc_client,
                hc_config.as_ref(),
                Ping::Log,
                Some("proxy stopped"),
            )
            .await
        }
        Err(e) => {
            let msg = format!("proxy failed: {e:#}");
            healthchecks::ping(&hc_client, hc_config.as_ref(), Ping::Fail, Some(&msg)).await;
        }
    }

    result?;
    Ok(())
}
