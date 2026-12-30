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
use shared::{Args, config, logging, service};
use srp_gateway::{DEFAULT_MAX_CONNECTIONS_PER_CLIENT, Gateway};

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse_args("srp_gateway");
    let config: config::GatewayConfig = config::load(&args.config)?;
    logging::init_from(&args, config.logging.as_ref())?;

    let settings = config.gateway;
    let max_connections_per_client = settings
        .max_connections_per_client
        .unwrap_or(DEFAULT_MAX_CONNECTIONS_PER_CLIENT);
    service::run(
        "gateway",
        config.healthchecks,
        config.syslog,
        |shutdown, syslog| async move {
            Gateway::bind(
                settings.bind_socket(),
                &settings.private_key,
                settings.pubkeys,
            )?
            .with_allowed_ports(settings.allowed_ports)?
            .with_allowed_server_names(settings.allowed_server_names)?
            .with_max_connections_per_client(max_connections_per_client)
            .with_syslog(syslog)
            .run(shutdown)
            .await
        },
    )
    .await?;
    Ok(())
}
