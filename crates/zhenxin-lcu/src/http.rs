use crate::token::{get_auth, AuthError, Credentials};
use reqwest::{Client, Response, StatusCode};
use serde::de::DeserializeOwned;
use std::{sync::LazyLock, time::Duration};
use tokio::sync::{Mutex, Semaphore};

#[derive(Debug, thiserror::Error)]
pub enum LcuError {
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error("HTTP: {0}")]
    Http(#[from] reqwest::Error),
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Invalid(String),
}

static LOCAL: LazyLock<Client> = LazyLock::new(|| {
    Client::builder()
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
        .expect("LCU client")
});
static EXTERNAL: LazyLock<Client> = LazyLock::new(|| {
    Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .expect("CDN client")
});
static AUTH: Mutex<Option<Credentials>> = Mutex::const_new(None);
static READS: Semaphore = Semaphore::const_new(5);

pub fn external_client() -> &'static Client {
    &EXTERNAL
}

async fn credentials(refresh: bool) -> Result<Credentials, LcuError> {
    let mut cached = AUTH.lock().await;
    if !refresh {
        if let Some(c) = cached.as_ref() {
            return Ok(c.clone());
        }
    }
    *cached = None;
    let c = tokio::task::spawn_blocking(get_auth)
        .await
        .map_err(|_| LcuError::Invalid("auth task failed".into()))??;
    *cached = Some(c.clone());
    Ok(c)
}

async fn request(path: &str) -> Result<Response, LcuError> {
    for retry in [false, true] {
        let c = credentials(retry).await?;
        let url = format!(
            "https://127.0.0.1:{}/{}",
            c.port,
            path.trim_start_matches('/')
        );
        match LOCAL
            .get(url)
            .basic_auth("riot", Some(&c.token))
            .send()
            .await
        {
            Ok(r) if !retry && r.status() == StatusCode::UNAUTHORIZED => continue,
            Err(e) if !retry && e.is_connect() => continue,
            result => return Ok(result?),
        }
    }
    unreachable!()
}

pub(crate) async fn optional<T: DeserializeOwned>(path: &str) -> Result<Option<T>, LcuError> {
    let _permit = READS.acquire().await.expect("static semaphore");
    let r = request(path).await?;
    if matches!(r.status(), StatusCode::NOT_FOUND | StatusCode::NO_CONTENT) {
        return Ok(None);
    }
    Ok(Some(r.error_for_status()?.json().await?))
}

pub(crate) async fn get<T: DeserializeOwned>(path: &str) -> Result<T, LcuError> {
    let _permit = READS.acquire().await.expect("static semaphore");
    Ok(request(path).await?.error_for_status()?.json().await?)
}

pub(crate) async fn bytes(path: &str) -> Result<Vec<u8>, LcuError> {
    let _permit = READS.acquire().await.expect("static semaphore");
    Ok(request(path)
        .await?
        .error_for_status()?
        .bytes()
        .await?
        .to_vec())
}
