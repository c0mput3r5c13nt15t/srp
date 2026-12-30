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

//! Monitoring via healthchecks.io compatible ping URLs.

use std::time::Duration;

use log::{debug, warn};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::config::HealthchecksSettings;

const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_ATTEMPTS: u64 = 3;

/// Time between two heartbeats if the config does not set `interval`.
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(60);

/// What a ping tells the monitoring server.
#[derive(Clone, Copy, Debug)]
pub enum Ping {
    Start,
    Success,
    Fail,
    Log,
}

impl Ping {
    /// What the ping URL ends with.
    fn url_suffix(self) -> &'static str {
        match self {
            Self::Start => "/start",
            Self::Success => "",
            Self::Fail => "/fail",
            Self::Log => "/log",
        }
    }
}

fn interval(config: &HealthchecksSettings) -> Duration {
    config
        .interval
        .map_or(DEFAULT_INTERVAL, Duration::from_secs)
}

/// The HTTP client for all pings.
///
/// # Panics
///
/// If the TLS backend cannot be initialised. That does not depend on
/// runtime input.
pub fn build_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .build()
        .expect("failed to build http client")
}

/// Send one ping, with `body` as its message. Failed attempts are repeated
/// and logged. Without `config`, nothing happens.
pub async fn ping(
    client: &reqwest::Client,
    config: Option<&HealthchecksSettings>,
    kind: Ping,
    body: Option<&str>,
) {
    let Some(config) = config else { return };
    let url = format!("{}{}", config.url, kind.url_suffix());

    for attempt in 1..=MAX_ATTEMPTS {
        let request = match body {
            Some(body) => client.post(&url).body(body.to_owned()),
            None => client.get(&url),
        };
        match request
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
        {
            Ok(_) => {
                debug!("healthchecks ping {kind:?} sent");
                return;
            }
            Err(e) => {
                // The ping URL contains a secret: keep it out of the logs (SEC-7).
                let e = e.without_url();
                warn!("healthchecks ping {kind:?} failed (attempt {attempt}/{MAX_ATTEMPTS}): {e}");
                if attempt < MAX_ATTEMPTS {
                    tokio::time::sleep(Duration::from_secs(attempt)).await;
                }
            }
        }
    }
}

/// Send a [`Ping::Success`] at the configured interval until `shutdown` is
/// cancelled. Without `config`, the task ends at once.
pub fn spawn_heartbeat(
    client: reqwest::Client,
    config: Option<HealthchecksSettings>,
    shutdown: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        debug!("spawn healthchecks heartbeat");
        let Some(config) = config else { return };
        let mut ticker = tokio::time::interval(interval(&config));
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = ticker.tick() => ping(&client, Some(&config), Ping::Success, None).await,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::mpsc,
        time::timeout,
    };

    /// A monitoring server that answers the first request with `first` and
    /// all later ones with 200. Yields the requests it receives.
    async fn server(
        first: &'static str,
    ) -> (HealthchecksSettings, mpsc::UnboundedReceiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = HealthchecksSettings {
            url: format!("http://{}/uuid", listener.local_addr().unwrap()),
            interval: Some(1),
        };
        let (requests, received) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut status = first;
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = vec![0; 4096];
                let mut request = String::new();
                // The headers and the body may arrive separately.
                while !request.contains("\r\n\r\n")
                    || (request.starts_with("POST") && request.ends_with("\r\n\r\n"))
                {
                    let len = stream.read(&mut buf).await.unwrap();
                    if len == 0 {
                        break; // closed early; reading again would never end
                    }
                    request.push_str(std::str::from_utf8(&buf[..len]).unwrap());
                }
                let answer =
                    format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                stream.write_all(answer.as_bytes()).await.unwrap();
                let _ = requests.send(request);
                status = "200 OK";
            }
        });
        (config, received)
    }

    #[tokio::test]
    async fn failure_ping_contains_the_reason() {
        let (config, mut requests) = server("200 OK").await;
        ping(&build_client(), Some(&config), Ping::Fail, Some("reason")).await;
        let request = requests.recv().await.unwrap();
        assert!(request.starts_with("POST /uuid/fail "), "{request}");
        assert!(request.ends_with("reason"), "{request}");
    }

    #[tokio::test]
    async fn failed_ping_is_repeated() {
        let (config, mut requests) = server("500 Internal Server Error").await;
        ping(&build_client(), Some(&config), Ping::Success, None).await;
        for _ in 0..2 {
            let request = requests.try_recv().expect("not repeated");
            assert!(request.starts_with("GET /uuid "), "{request}");
        }
        assert!(requests.try_recv().is_err(), "repeated after a success");
    }

    #[tokio::test]
    async fn heartbeat_repeats_until_shutdown() {
        let (config, mut requests) = server("200 OK").await;
        let shutdown = CancellationToken::new();
        let heartbeat = spawn_heartbeat(build_client(), Some(config), shutdown.clone());
        for _ in 0..2 {
            timeout(Duration::from_secs(5), requests.recv())
                .await
                .expect("no heartbeat");
        }
        shutdown.cancel();
        timeout(Duration::from_secs(5), heartbeat)
            .await
            .expect("heartbeat ignores the shutdown")
            .unwrap();
    }
}
