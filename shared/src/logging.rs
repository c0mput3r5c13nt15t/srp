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

use log::{LevelFilter, info};
use std::path::Path;
use thiserror::Error;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{cli::Args, config::Logging};

#[derive(Debug, Error, PartialEq, Eq)]
pub enum LoggingError {
    #[error("Conflicting logging arguments: --quiet, --verbose and --debug are mutually exclusive")]
    ConflictingArguments,
}

/// Set up logging from the command line flags and the optional `[logging]`
/// section of the config file.
pub fn init_from(args: &Args, file: Option<&Logging>) -> Result<(), fern::InitError> {
    // clap already rejects conflicting flags (see `cli::Args`).
    let stdout_level = stdout_log_level_filter_from_arguments(args.quiet, args.verbose, args.debug)
        .unwrap_or(LevelFilter::Warn);
    match file {
        Some(file) => init(stdout_level, Some(&file.log_file), file.log_level),
        None => init(stdout_level, None, None),
    }
}

/// RFC 3339 in UTC with whole seconds, e.g. `2026-12-11T02:10:28Z`.
fn timestamp(now: OffsetDateTime) -> String {
    now.to_offset(time::UtcOffset::UTC)
        .replace_nanosecond(0)
        .ok()
        .and_then(|t| t.format(&Rfc3339).ok())
        .unwrap_or_else(|| "????-??-??T??:??:??Z".to_owned())
}

pub fn stdout_log_level_filter_from_arguments(
    quiet: bool,
    verbose: bool,
    debug: bool,
) -> Result<LevelFilter, LoggingError> {
    if (quiet && verbose) || (quiet && debug) || (verbose && debug) {
        return Err(LoggingError::ConflictingArguments);
    }

    Ok(if quiet {
        LevelFilter::Error
    } else if verbose {
        LevelFilter::Info
    } else if debug {
        LevelFilter::Debug
    } else {
        LevelFilter::Warn
    })
}

pub fn init(
    stdout_logging_level_filter: LevelFilter,
    file_logging_path: Option<&Path>,
    file_logging_level_filter: Option<LevelFilter>,
) -> Result<(), fern::InitError> {
    let mut logger = fern::Dispatch::new()
        .format(|out, message, record| {
            out.finish(format_args!(
                "{} {} {} ({})",
                timestamp(OffsetDateTime::now_utc()),
                record.level(),
                message,
                record.target(),
            ))
        })
        .level(LevelFilter::Trace)
        .chain(
            fern::Dispatch::new()
                .level(stdout_logging_level_filter)
                .chain(std::io::stdout()),
        );

    if let Some(file_logging_path) = file_logging_path {
        let file = fern::log_file(file_logging_path)?;

        logger = logger.chain(
            fern::Dispatch::new()
                .level(file_logging_level_filter.unwrap_or(LevelFilter::Warn))
                .chain(file),
        );
    };

    logger.apply()?;

    info!(
        "logging to stdout with level {}",
        stdout_logging_level_filter
    );
    if let Some(file_logging_path) = file_logging_path {
        info!(
            "logging to file {:?} with level {}",
            file_logging_path,
            file_logging_level_filter.unwrap_or(LevelFilter::Warn)
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_is_rfc3339_utc_seconds() {
        let t = time::Date::from_calendar_date(2026, time::Month::December, 11)
            .unwrap()
            .with_hms_nano(2, 10, 28, 123_456_789)
            .unwrap()
            .assume_offset(time::UtcOffset::from_hms(1, 0, 0).unwrap());
        assert_eq!(timestamp(t), "2026-12-11T01:10:28Z");
    }

    #[test]
    fn log_level_from_flags() {
        let level = |q, v, d| stdout_log_level_filter_from_arguments(q, v, d);
        assert_eq!(level(false, false, false), Ok(LevelFilter::Warn));
        assert_eq!(level(true, false, false), Ok(LevelFilter::Error));
        assert_eq!(level(false, true, false), Ok(LevelFilter::Info));
        assert_eq!(level(false, false, true), Ok(LevelFilter::Debug));
    }

    #[test]
    fn conflicting_flags_are_rejected() {
        for (q, v, d) in [
            (true, true, false),
            (true, false, true),
            (false, true, true),
            (true, true, true),
        ] {
            assert_eq!(
                stdout_log_level_filter_from_arguments(q, v, d),
                Err(LoggingError::ConflictingArguments)
            );
        }
    }
}
