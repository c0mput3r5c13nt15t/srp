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

//! Lifecycle shared by both binaries: signal handling, healthchecks
//! heartbeat, the final healthchecks ping and the syslog connection.

use std::{error::Error, future::Future};

use log::info;
use tokio_util::sync::CancellationToken;

use crate::{
    config::{self, HealthchecksSettings, SyslogSettings},
    healthchecks::{self, Ping},
    syslog::Syslog,
};

/// Run `service` until it returns or the process receives SIGINT (Ctrl+C) or
/// SIGTERM.
///
/// While it runs, a healthchecks heartbeat is sent if `healthchecks` is
/// configured or the `HEALTHCHECKS_URL` environment variable is set. When it
/// ends, a final `log` ping (`"{name} stopped"`) or `fail` ping
/// (`"{name} failed: {error chain}"`) is sent.
///
/// `service` also receives the connection to the syslog server (as program
/// `srp_{name}`). Without `syslog` settings, it discards all events.
pub async fn run<F, Fut, E>(
    name: &str,
    healthchecks: Option<HealthchecksSettings>,
    syslog: Option<SyslogSettings>,
    service: F,
) -> Result<(), E>
where
    F: FnOnce(CancellationToken, Syslog) -> Fut,
    Fut: Future<Output = Result<(), E>>,
    E: Error + 'static,
{
    let healthchecks = config::resolve_healthchecks(healthchecks);

    let shutdown = CancellationToken::new();
    let on_signal = shutdown.clone();
    tokio::spawn(async move {
        let signal = shutdown_signal().await;
        info!("{signal} received, shutting down");
        on_signal.cancel();
    });

    let http_client = healthchecks::build_client();
    let heartbeat =
        healthchecks::spawn_heartbeat(http_client.clone(), healthchecks.clone(), shutdown.clone());

    let (syslog, syslog_task) = match syslog {
        Some(settings) => {
            let (syslog, task) = Syslog::start(&settings, &format!("srp_{name}"));
            (syslog, Some(task))
        }
        None => (Syslog::default(), None),
    };

    let result = service(shutdown.clone(), syslog).await;
    if let Some(task) = syslog_task {
        task.finish().await;
    }

    // Stop the heartbeat before sending the final ping.
    shutdown.cancel();
    let _ = heartbeat.await;

    let (kind, msg) = match &result {
        Ok(()) => (Ping::Log, format!("{name} stopped")),
        Err(e) => (Ping::Fail, format!("{name} failed: {}", error_chain(e))),
    };
    healthchecks::ping(&http_client, healthchecks.as_ref(), kind, Some(&msg)).await;

    result
}

/// Wait for Ctrl+C (SIGINT) or, on Unix, SIGTERM, which `systemctl stop` and
/// `docker stop` send. Returns the name of the signal.
async fn shutdown_signal() -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => tokio::select! {
                _ = tokio::signal::ctrl_c() => "SIGINT",
                _ = sigterm.recv() => "SIGTERM",
            },
            Err(e) => {
                log::warn!("cannot listen for SIGTERM: {e}");
                let _ = tokio::signal::ctrl_c().await;
                "SIGINT"
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        "Ctrl+C"
    }
}

/// `error: cause: root cause`, like anyhow's `{:#}`.
pub fn error_chain(error: &(dyn Error + 'static)) -> String {
    let mut msg = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        msg.push_str(": ");
        msg.push_str(&cause.to_string());
        source = cause.source();
    }
    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, thiserror::Error)]
    #[error("outer")]
    struct Outer(#[source] std::io::Error);

    #[test]
    fn error_chain_joins_all_causes() {
        let error = Outer(std::io::Error::other("inner"));
        assert_eq!(error_chain(&error), "outer: inner");
    }

    #[tokio::test]
    async fn run_passes_the_result_through() {
        let ok: Result<(), Outer> = run("svc", None, None, |_, _| async { Ok(()) }).await;
        assert!(ok.is_ok());

        let err = run("svc", None, None, |_, _| async {
            Err(Outer(std::io::Error::other("boom")))
        })
        .await;
        assert_eq!(error_chain(&err.unwrap_err()), "outer: boom");
    }

    #[tokio::test]
    async fn run_cancels_the_token_after_the_service_ends() {
        let mut token = None;
        let _: Result<(), Outer> = run("svc", None, None, |shutdown, _| {
            token = Some(shutdown);
            async { Ok(()) }
        })
        .await;
        assert!(token.unwrap().is_cancelled());
    }
}
