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

use crate::config::Healthcheck;
use log::{debug, warn};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_ATTEMPTS: u64 = 3;
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug)]
pub enum Ping {
    Start,
    Success,
    Fail,
    Log,
}

fn suffix(kind: Ping) -> &'static str {
    match kind {
        Ping::Start => "/start",
        Ping::Success => "",
        Ping::Fail => "/fail",
        Ping::Log => "/log",
    }
}

fn interval(config: &Healthcheck) -> Duration {
    config
        .interval
        .map(Duration::from_secs)
        .unwrap_or(DEFAULT_INTERVAL)
}

pub fn client_build() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .build()
        .expect("failed to build http client")
}

pub async fn ping(
    client: &reqwest::Client,
    config: Option<&Healthcheck>,
    kind: Ping,
    body: Option<&str>,
) {
    let Some(config) = config else { return };
    let url = format!("{}{}", config.url, suffix(kind));

    for attempt in 1..=MAX_ATTEMPTS {
        let req = match body {
            Some(b) => client.post(&url).body(b.to_owned()),
            None => client.get(&url),
        };
        match req.send().await.and_then(|r| r.error_for_status()) {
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

pub fn spawn_heartbeat(
    client: reqwest::Client,
    config: Option<Healthcheck>,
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
    async fn server(first: &'static str) -> (Healthcheck, mpsc::UnboundedReceiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = Healthcheck {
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
        ping(&client_build(), Some(&config), Ping::Fail, Some("reason")).await;
        let request = requests.recv().await.unwrap();
        assert!(request.starts_with("POST /uuid/fail "), "{request}");
        assert!(request.ends_with("reason"), "{request}");
    }

    #[tokio::test]
    async fn failed_ping_is_repeated() {
        let (config, mut requests) = server("500 Internal Server Error").await;
        ping(&client_build(), Some(&config), Ping::Success, None).await;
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
        let heartbeat = spawn_heartbeat(client_build(), Some(config), shutdown.clone());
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
