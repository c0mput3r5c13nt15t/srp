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

//! Command line interface shared by `srp_gateway` and `srp_proxy`.

use clap::Parser;

#[derive(Parser, Debug)]
#[command(name = "srp")]
#[command(about = "Secure reverse proxy for exposing services in private networks.")]
pub struct Args {
    // See https://clig.dev/ for reference

    // Config file
    #[arg(short = 'c')]
    #[arg(long = "config")]
    #[arg(value_name = "CONFIG_FILE")]
    #[arg(help = "Config file in toml format")]
    pub config: String,

    // Logging
    // Log by default: ERROR, WARN

    // Only log ERROR
    #[arg(short = 'q')]
    #[arg(long = "quiet")]
    #[arg(help = "Only output errors")]
    pub quiet: bool,

    // Also log INFO
    #[arg(short = 'v')]
    #[arg(long = "verbose")]
    #[arg(help = " ")]
    pub verbose: bool,

    // Also log DEBUG
    #[arg(short = 'd')]
    #[arg(long = "debug")]
    #[arg(help = "Show debugging output")]
    pub debug: bool,
}

impl Args {
    pub fn parse_args() -> Self {
        use clap::Parser; // bring trait into scope internally
        Self::parse()
    }
}
