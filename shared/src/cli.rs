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

use clap::{CommandFactory, FromArgMatches, Parser};
use log::LevelFilter;

#[derive(Parser, Debug)]
#[command(name = "srp")]
#[command(version)]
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
    #[arg(conflicts_with_all = ["verbose", "debug"])]
    pub quiet: bool,

    // Also log INFO
    #[arg(short = 'v')]
    #[arg(long = "verbose")]
    #[arg(help = "Also output informational messages")]
    #[arg(conflicts_with = "debug")]
    pub verbose: bool,

    // Also log DEBUG
    #[arg(short = 'd')]
    #[arg(long = "debug")]
    #[arg(help = "Show debugging output")]
    pub debug: bool,
}

impl Args {
    /// Parse the command line. `binary` is the name that `--version` shows.
    ///
    /// Exits the process for `--help`, `--version` and invalid arguments.
    pub fn parse_args(binary: &'static str) -> Self {
        let matches = Self::command().name(binary).get_matches();
        Self::from_arg_matches(&matches).unwrap_or_else(|e| e.exit())
    }

    /// What to log to stdout. At most one of the flags is set, because the
    /// parser rejects combinations.
    pub fn log_level(&self) -> LevelFilter {
        if self.quiet {
            LevelFilter::Error
        } else if self.verbose {
            LevelFilter::Info
        } else if self.debug {
            LevelFilter::Debug
        } else {
            LevelFilter::Warn
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_is_required() {
        assert!(Args::try_parse_from(["srp"]).is_err());
        let args = Args::try_parse_from(["srp", "-c", "x.toml", "-v"]).unwrap();
        assert_eq!(args.config, "x.toml");
        assert!(args.verbose);
    }

    #[test]
    fn version_needs_no_config() {
        let error = Args::command()
            .name("srp_gateway")
            .try_get_matches_from(["srp_gateway", "--version"])
            .unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::DisplayVersion);
        assert_eq!(
            error.to_string(),
            format!("srp_gateway {}\n", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn log_level_follows_the_flags() {
        let level = |flags: &[&str]| {
            Args::try_parse_from(["srp", "-c", "x.toml"].iter().chain(flags))
                .unwrap()
                .log_level()
        };
        assert_eq!(level(&[]), LevelFilter::Warn);
        assert_eq!(level(&["-q"]), LevelFilter::Error);
        assert_eq!(level(&["-v"]), LevelFilter::Info);
        assert_eq!(level(&["-d"]), LevelFilter::Debug);
    }

    #[test]
    fn log_level_flags_are_mutually_exclusive() {
        // BUG-9: used to print an error and continue with WARN.
        for flags in [["-q", "-v"], ["-q", "-d"], ["-v", "-d"]] {
            let result = Args::try_parse_from(["srp", "-c", "x.toml", flags[0], flags[1]]);
            assert!(result.is_err(), "{flags:?} accepted");
        }
    }
}
