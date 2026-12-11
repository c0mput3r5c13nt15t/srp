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
                warn!("healthchecks ping {kind:?} failed (attempt {attempt}/{MAX_ATTEMPTS}): {e}");
                if attempt < MAX_ATTEMPTS {
                    tokio::time::sleep(Duration::from_secs(attempt)).await;
                }
            }
        }
    }
}

pub async fn spawn_fail(
    client: &reqwest::Client,
    config: Option<&Healthcheck>,
    msg: impl Into<String>,
) {
    let msg = msg.into();
    let Some(config) = config.cloned() else {
        return;
    };
    let client = client.clone();

    tokio::spawn(async move { ping(&client, Some(&config), Ping::Fail, Some(&msg)).await });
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
