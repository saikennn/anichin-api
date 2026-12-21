use crate::{env, number, parser, Error, Job};
use reqwest::{Client, Url};
use serde_json::Value;
use std::{sync::Arc, time::Duration};

#[async_trait::async_trait]
pub trait Provider: Send + Sync {
    fn name(&self) -> &'static str;
    async fn fetch(&self, job: &Job) -> Result<Value, Error>;
}

pub struct Fixture;

#[async_trait::async_trait]
impl Provider for Fixture {
    fn name(&self) -> &'static str {
        "fixture"
    }

    async fn fetch(&self, job: &Job) -> Result<Value, Error> {
        let html = match job.kind {
            "detail" | "episodes" if job.id == "awan" => include_str!("../fixtures/detail.html"),
            "episode" if job.id == "awan-episode-1" => include_str!("../fixtures/one.html"),
            "episode" if job.id == "awan-episode-2" => include_str!("../fixtures/two.html"),
            "genres" => include_str!("../fixtures/list.html"),
            "search" if !"legenda awan".contains(&job.id.to_lowercase()) => {
                "<div class='no-results'></div>"
            }
            "genre" if job.id != "fantasi" => return Err(Error::Missing),
            "home" | "search" | "genre" if job.page == 1 => include_str!("../fixtures/list.html"),
            "home" | "search" | "genre" => "<div class='no-results'></div>",
            _ => return Err(Error::Missing),
        };
        parser::parse(html, job, &Url::parse("https://example.invalid/").unwrap())
    }
}

const MAX_HTML_BYTES: usize = 2_000_000;

fn transport_error(error: reqwest::Error) -> Error {
    if error.is_timeout() {
        Error::Timeout
    } else {
        Error::Upstream
    }
}

fn retry_seconds(header: &str) -> Option<u64> {
    let value = header.trim();
    if let Ok(seconds) = value.parse() {
        return Some(seconds);
    }
    let date = httpdate::parse_http_date(value).ok()?;
    let wait = date
        .duration_since(std::time::SystemTime::now())
        .unwrap_or_default();
    Some(wait.as_secs() + u64::from(wait.subsec_nanos() > 0))
}

fn html_response(response: &reqwest::Response) -> bool {
    let Some(header) = response.headers().get(reqwest::header::CONTENT_TYPE) else {
        return false;
    };
    let Ok(value) = header.to_str() else {
        return false;
    };
    let mime = value.split(';').next().unwrap_or_default().trim();
    mime.eq_ignore_ascii_case("text/html") || mime.eq_ignore_ascii_case("application/xhtml+xml")
}

struct Anichin {
    resume_at: std::sync::Mutex<tokio::time::Instant>,
    base: Url,
    client: Client,
}

pub fn configured() -> Arc<dyn Provider> {
    match env("DEFAULT_PROVIDER", "fixture").as_str() {
        "fixture" => Arc::new(Fixture),
        "tvmaze" => Arc::new(crate::tvmaze::Tvmaze::new()),
        "anichin" => {
            let base = Url::parse(&env("ANICHIN_BASE_URL", "")).expect("HTTPS origin required");
            assert!(
                base.scheme() == "https"
                    && base.domain().is_some()
                    && base.domain() == Some(env("ALLOWED_HOST", "").as_str())
                    && base.port().is_none()
                    && base.username().is_empty()
                    && base.password().is_none()
                    && base.path() == "/"
                    && base.query().is_none()
                    && base.fragment().is_none()
            );
            Arc::new(Anichin {
                resume_at: std::sync::Mutex::new(tokio::time::Instant::now()),
                base,
                client: Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .user_agent("DonghuaKu/0.6")
                    .connect_timeout(Duration::from_secs(number("CONNECT_TIMEOUT_SECONDS", 3)))
                    .timeout(Duration::from_secs(number("REQUEST_TIMEOUT_SECONDS", 10)))
                    .build()
                    .unwrap(),
            })
        }
        _ => panic!("unknown DEFAULT_PROVIDER"),
    }
}

#[async_trait::async_trait]
impl Provider for Anichin {
    fn name(&self) -> &'static str {
        "anichin"
    }

    async fn fetch(&self, job: &Job) -> Result<Value, Error> {
        let path = job.path();
        match self.fetch_path(job, &path).await {
            Err(Error::Missing) if matches!(job.kind, "detail" | "episodes") => {
                self.fetch_path(job, &format!("/seri{path}")).await
            }
            result => result,
        }
    }
}

impl Anichin {
    async fn fetch_path(&self, job: &Job, path: &str) -> Result<Value, Error> {
        let mut url = self.base.clone();
        url.set_path(path);
        if job.kind == "search" {
            url.query_pairs_mut().append_pair("s", &job.id);
        }
        for attempt in 0..3 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(150 << (attempt - 1))).await;
            }
            {
                let deadline = self.resume_at.lock().map_err(|_| Error::Internal)?;
                if tokio::time::Instant::now() < *deadline {
                    return Err(Error::Busy);
                }
            }
            let mut response = match self.client.get(url.clone()).send().await {
                Ok(r) => r,
                Err(e) if attempt < 2 && (e.is_timeout() || e.is_connect()) => continue,
                Err(e) => return Err(transport_error(e)),
            };
            match response.status().as_u16() {
                200 => (),
                401 | 403 => return Err(Error::Denied),
                404 => return Err(Error::Missing),
                429 | 503
                    if response.status().as_u16() == 429
                        || response
                            .headers()
                            .contains_key(reqwest::header::RETRY_AFTER) =>
                {
                    let seconds = response
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|header| header.to_str().ok())
                        .and_then(retry_seconds)
                        .unwrap_or(60)
                        .clamp(1, 86400);
                    let mut until = self.resume_at.lock().map_err(|_| Error::Internal)?;
                    *until =
                        (*until).max(tokio::time::Instant::now() + Duration::from_secs(seconds));
                    tracing::warn!(seconds, "provider paused");
                    return Err(Error::Busy);
                }
                502..=504 if attempt < 2 => continue,
                504 => return Err(Error::Timeout),
                _ => return Err(Error::Upstream),
            }
            if !html_response(&response) {
                return Err(Error::Parse);
            }
            if response
                .content_length()
                .is_some_and(|len| len > MAX_HTML_BYTES as u64)
            {
                return Err(Error::Upstream);
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
                if bytes.len() + chunk.len() > MAX_HTML_BYTES {
                    return Err(Error::Upstream);
                }
                bytes.extend_from_slice(&chunk);
            }
            let html = String::from_utf8(bytes).map_err(|_| Error::Parse)?;
            let job = job.clone();
            return tokio::task::spawn_blocking(move || parser::parse(&html, &job, &url))
                .await
                .map_err(|_| Error::Internal)?;
        }
        Err(Error::Upstream)
    }
}

#[cfg(test)]
#[path = "provider_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "mvp_tests.rs"]
mod mvp_tests;

#[cfg(test)]
mod series_paths {
    use super::*;
    use axum::{http::StatusCode, response::Html, routing::get, Router};

    #[tokio::test]
    async fn series_fallback_only_for_missing_series() {
        let page = include_str!("../fixtures/detail.html");
        let app = Router::new()
            .route("/seri/awan/", get(move || async move { Html(page) }))
            .route("/blocked/", get(|| async { StatusCode::FORBIDDEN }))
            .route("/seri/blocked/", get(move || async move { Html(page) }));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}/", socket.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move {
            axum::serve(socket, app).await.unwrap();
        });
        let provider = Anichin {
            base,
            client: Client::builder().no_proxy().build().unwrap(),
            resume_at: std::sync::Mutex::new(tokio::time::Instant::now()),
        };
        let mut job = Job {
            kind: "detail",
            id: "awan".into(),
            page: 1,
        };
        assert!(provider.fetch(&job).await.is_ok());
        job.kind = "episodes";
        let data = provider.fetch(&job).await.unwrap();
        assert_eq!(data["episodes"].as_array().unwrap().len(), 2);
        job.kind = "episode";
        assert!(matches!(provider.fetch(&job).await, Err(Error::Missing)));
        job.kind = "detail";
        job.id = "blocked".into();
        assert!(matches!(provider.fetch(&job).await, Err(Error::Denied)));
        server.abort();
    }
}
