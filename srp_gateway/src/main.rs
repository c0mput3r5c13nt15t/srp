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

use anyhow::Result;
use log::{LevelFilter, info};
use shared::healthchecks::{self, Ping};
use srp_gateway::Gateway;
use std::{
    net::{IpAddr, SocketAddr},
    path::Path,
};
use tokio::signal;
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Parse arguments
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
    let config = shared::config::parse_gateway_config(&args.config);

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
    let bind_socket = SocketAddr::new(
        IpAddr::V4(config.gateway.bind_addr),
        config.gateway.bind_port,
    );

    // Setup healthchecks
    let hc_client = healthchecks::client_build();
    let hc_config = config.healthchecks;

    //
    let shutdown = CancellationToken::new();
    let shutdown_clone = shutdown.clone();
    tokio::spawn(async move {
        let _ = signal::ctrl_c().await;
        info!("ctrl+c received");
        shutdown_clone.cancel();
    });

    let heartbeat =
        healthchecks::spawn_heartbeat(hc_client.clone(), hc_config.clone(), shutdown.clone());

    let result = async {
        Gateway::bind(bind_socket, config.gateway.pubkeys)?
            .run(shutdown.clone())
            .await
    }
    .await;

    //shutdown heartbeat before sending final ping
    shutdown.cancel();
    let _ = heartbeat.await;

    match &result {
        Ok(()) => {
            healthchecks::ping(
                &hc_client,
                hc_config.as_ref(),
                Ping::Log,
                Some("gateway stopped"),
            )
            .await
        }
        Err(e) => {
            let msg = format!("gateway failed: {e:#}");
            healthchecks::ping(&hc_client, hc_config.as_ref(), Ping::Fail, Some(&msg)).await
        }
    }

    result?;
    Ok(())
}
