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

//! Logging to stdout and, optionally, to a file.

use log::{LevelFilter, info};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{cli::Args, config::LoggingSettings};

const DEFAULT_FILE_LEVEL: LevelFilter = LevelFilter::Warn;

/// Set up logging from the command line flags and the optional `[logging]`
/// section of the config file.
pub fn init_from(args: &Args, file: Option<&LoggingSettings>) -> Result<(), fern::InitError> {
    let stdout_level = args.log_level();
    let mut logger = fern::Dispatch::new()
        .format(|out, message, record| {
            out.finish(format_args!(
                "{} {} {message} ({})",
                timestamp(OffsetDateTime::now_utc()),
                record.level(),
                record.target(),
            ));
        })
        .level(LevelFilter::Trace)
        .chain(
            fern::Dispatch::new()
                .level(stdout_level)
                .chain(std::io::stdout()),
        );
    if let Some(file) = file {
        logger = logger.chain(
            fern::Dispatch::new()
                .level(file.log_level.unwrap_or(DEFAULT_FILE_LEVEL))
                .chain(fern::log_file(&file.log_file)?),
        );
    }
    logger.apply()?;

    info!("logging to stdout with level {stdout_level}");
    if let Some(file) = file {
        info!(
            "logging to file {:?} with level {}",
            file.log_file,
            file.log_level.unwrap_or(DEFAULT_FILE_LEVEL)
        );
    }
    Ok(())
}

/// RFC 3339 in UTC with whole seconds, e.g. `2026-12-11T02:10:28Z`.
fn timestamp(now: OffsetDateTime) -> String {
    now.to_offset(time::UtcOffset::UTC)
        .replace_nanosecond(0)
        .ok()
        .and_then(|t| t.format(&Rfc3339).ok())
        .unwrap_or_else(|| "????-??-??T??:??:??Z".to_owned())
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
}
