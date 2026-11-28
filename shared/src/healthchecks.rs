use std::time::Duration;
use uuid::Uuid;

#[derive(Clone, Copy)]
pub enum Ping{
    Success,
    Fail,
    Log,
}

fn suffix(kind: Ping) -> &'static str {
    match kind{
        Ping::Success => "",
        Ping::Fail => "/fail",
        Ping::Log => "/log",
    }
}

pub fn client_build() -> reqwest::Client{
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("failed to build http client")
}

pub fn url_from_env() -> Option<String>{
    std::env::var("HEALTHCHECKS_URL").ok()
}

pub async fn ping(
    client: &reqwest::Client,
    base_url: Option<&str>,
    kind: Ping,
    rid: Uuid,
    body: Option<&str>
) {
    let Some(base) = base_url else { return };
    let url = format!("{}{}?rid={rid}", base.trim_end_matches('/'), suffix(kind));

    for attempt in 1..=3u64 {
        let req = match body {
            Some(b) => client.post(&url).body(b.to_owned()),
            None => client.get(&url)
        };
        match req.send().await.and_then(|r| r.error_for_status()) {
            Ok(_) => return,
            Err(e) => {
                tracing::warn!(attempt, error = %e, "healthcheck ping failed");
                tokio::time::sleep(Duration::from_secs(attempt)).await;
            }
        }
    }
}

