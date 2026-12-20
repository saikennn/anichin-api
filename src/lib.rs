pub mod parser;
pub mod provider;
mod service;
mod tvmaze;

use axum::{
    extract::{ConnectInfo, MatchedPath, Query, Request, State},
    http::{HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use service::Service;
use std::{net::SocketAddr, sync::Arc};
use tower_http::cors::CorsLayer;

pub fn env(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.into())
}

pub fn number(key: &str, default: u64) -> u64 {
    env(key, &default.to_string())
        .parse()
        .ok()
        .filter(|n| *n > 0)
        .expect("invalid positive integer")
}

#[derive(Debug)]
pub enum Error {
    Invalid,
    Missing,
    Limited,
    Internal,
    Denied,
    Upstream,
    Parse,
    Busy,
    Timeout,
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (status, code, msg) = match self {
            Self::Invalid => (400, "INVALID_REQUEST", "Invalid input"),
            Self::Missing => (404, "NOT_FOUND", "Resource not found"),
            Self::Limited => (429, "RATE_LIMIT", "Too many requests"),
            Self::Internal => (500, "INTERNAL_ERROR", "Internal error"),
            Self::Denied => (502, "PROVIDER_ACCESS_DENIED", "Provider denied access"),
            Self::Upstream => (
                502,
                "PROVIDER_UNAVAILABLE",
                "Upstream provider is unavailable",
            ),
            Self::Parse => (502, "PARSE_ERROR", "Unexpected provider response"),
            Self::Busy => (503, "UNAVAILABLE", "Service busy"),
            Self::Timeout => (504, "TIMEOUT", "Upstream timeout"),
        };
        if status >= 500 {
            tracing::warn!(code, status);
        }
        (
            StatusCode::from_u16(status).unwrap(),
            Json(json!({"success":false,"error":{"code":code,"message":msg}})),
        )
            .into_response()
    }
}

pub fn valid(s: &str) -> bool {
    (1..=150).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Clone)]
pub struct Job {
    pub kind: &'static str,
    pub id: String,
    pub page: u32,
}

impl Job {
    pub fn path(&self) -> String {
        let suffix = if self.page > 1 {
            format!("page/{}/", self.page)
        } else {
            String::new()
        };
        match self.kind {
            "detail" | "episodes" => format!("/donghua/{}/", self.id),
            "episode" => format!("/{}/", self.id),
            "genres" => "/genres/".into(),
            "genre" => format!("/genres/{}/{suffix}", self.id),
            _ => format!("/{suffix}"),
        }
    }

    pub fn key(&self, provider: &str) -> String {
        format!(
            "api:v1:{provider}:{}:{}:page-{}",
            self.kind, self.id, self.page
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    page: Option<u32>,
    provider: Option<String>,
    q: Option<String>,
}

async fn handle(
    State(s): State<Arc<Service>>,
    route: MatchedPath,
    uri: axum::http::Uri,
) -> Result<Json<Value>, Error> {
    let Query(p) = Query::<Params>::try_from_uri(&uri).map_err(|_| Error::Invalid)?;
    let provider = s.source.name();
    if p.provider.as_deref().unwrap_or(provider) != provider {
        return Err(Error::Invalid);
    }
    let page = p.page.unwrap_or(1);
    if !(1..=10000).contains(&page) {
        return Err(Error::Invalid);
    }
    let kind = match route.as_str() {
        "/api/v1/home" => "home",
        "/api/v1/search" => "search",
        "/api/v1/donghua/{slug}" => "detail",
        "/api/v1/donghua/{slug}/episodes" => "episodes",
        "/api/v1/episodes/{slug}" => "episode",
        "/api/v1/genres" => "genres",
        "/api/v1/genres/{slug}" => "genre",
        _ => return Err(Error::Missing),
    };
    if (kind != "search" && p.q.is_some())
        || (p.page.is_some() && !matches!(kind, "home" | "search" | "genre"))
    {
        return Err(Error::Invalid);
    }
    let id = match kind {
        "search" => {
            let q = p.q.as_deref().unwrap_or("").trim();
            if q.is_empty() || q.chars().count() > 100 || q.chars().any(char::is_control) {
                return Err(Error::Invalid);
            }
            q.to_owned()
        }
        "home" | "genres" => String::new(),
        _ => {
            let slug = uri.path().split('/').nth(4).ok_or(Error::Invalid)?;
            if !valid(slug) {
                return Err(Error::Invalid);
            }
            slug.to_owned()
        }
    };
    let (data, cached) = s.run(Job { kind, id, page }).await?;
    Ok(Json(
        json!({"success":true,"data":data,"meta":{"provider":provider,"cached":cached,"attribution":if provider=="tvmaze" {Some("TVmaze https://www.tvmaze.com/ CC BY-SA 4.0 https://creativecommons.org/licenses/by-sa/4.0/")}else{None}}}),
    ))
}

async fn guard(State(s): State<Arc<Service>>, req: Request, next: Next) -> Response {
    let start = std::time::Instant::now();
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map(|v| v.as_str().to_owned())
        .unwrap_or_default();
    let ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
        .unwrap_or(std::net::Ipv4Addr::LOCALHOST.into());
    let response = if req.uri().to_string().len() > 2048
        || req.headers().contains_key("transfer-encoding")
        || req
            .headers()
            .get("content-length")
            .is_some_and(|n| n != "0")
    {
        Error::Invalid.into_response()
    } else if route.starts_with("/api/") && !s.allow(ip) {
        Error::Limited.into_response()
    } else {
        next.run(req).await
    };
    let status = response.status().as_u16();
    s.record(status);
    tracing::info!(route, status, ms = start.elapsed().as_millis() as u64);
    response
}

pub fn app(source: Arc<dyn provider::Provider>) -> Router {
    router(Service::new(source))
}

/// In-process fixture benchmark, independent of external providers and Redis.
pub fn fixture_benchmark(cache: bool) -> Router {
    router(Service::configured(
        Arc::new(provider::Fixture),
        cache,
        None,
        0,
    ))
}

fn router(service: Service) -> Router {
    let state = Arc::new(service);
    let mut router = Router::new()
        .route("/health",get(|| async { Json(json!({"success":true,"data":{"status":"ok"},"meta":{"provider":"local","cached":false}})) }))
        .route("/metrics",get(|State(s): State<Arc<Service>>| async move { Json(s.metrics()) }))
        .route("/openapi.json",get(|| async { Json(serde_json::from_str::<Value>(include_str!("../openapi.json")).unwrap()) }));
    for path in include_str!("../routes.txt").lines() {
        router = router.route(path, get(handle));
    }
    let mut cors = CorsLayer::new();
    if let Ok(origin) = std::env::var("CORS_ORIGIN") {
        cors = cors
            .allow_origin(origin.parse::<HeaderValue>().unwrap())
            .allow_methods([axum::http::Method::GET]);
    }
    router
        .fallback(|| async { Error::Missing })
        .method_not_allowed_fallback(|| async { Error::Invalid })
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .layer(cors)
        .with_state(state)
}
