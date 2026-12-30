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
use srp_proxy::{ProxyOptions, run_proxy};

// One thread is enough for one tunnel, and faster: with several, each packet
// is handed over between them (arc42 chapter 9, decision 17).
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = Args::parse_args("srp_proxy");
    let config: config::ProxyConfig = config::load(&args.config)?;
    logging::init_from(&args, config.logging.as_ref())?;

    let mut options = ProxyOptions::from_settings(&config.proxy)?;
    service::run(
        "proxy",
        config.healthchecks,
        config.syslog,
        |shutdown, syslog| {
            options.syslog = syslog;
            run_proxy(options, shutdown)
        },
    )
    .await?;
    Ok(())
}
