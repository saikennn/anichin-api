use axum::{
    body::{to_bytes, Body},
    http::Request,
    Router,
};
use donghuaku::{
    app,
    provider::{Fixture, Provider},
    valid, Error, Job,
};
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

async fn get(router: &Router, path: &str, expected: u16) -> Value {
    let response = router
        .clone()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), expected, "{path}");
    let body = to_bytes(response.into_body(), 100000).await.unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["success"], expected == 200);
    json
}

#[tokio::test]
async fn contract() {
    let r = app(Arc::new(Fixture));
    get(&r, "/health", 200).await;
    let home = get(&r, "/api/v1/home", 200).await;
    assert_eq!(home["data"]["items"][0]["title"], "Legenda Awan");
    assert_eq!(home["meta"]["cached"], false);
    assert_eq!(get(&r, "/api/v1/home", 200).await["meta"]["cached"], true);
    assert_eq!(
        get(&r, "/api/v1/home?page=2", 200).await["data"]["pagination"]["current_page"],
        2
    );
    assert_eq!(
        get(&r, "/api/v1/search?q=xyz", 200).await["data"]["items"],
        serde_json::json!([])
    );
    get(&r, "/api/v1/search?q=awan", 200).await;
    get(&r, "/api/v1/genres", 200).await;
    get(&r, "/api/v1/genres/fantasi", 200).await;
    let detail = get(&r, "/api/v1/donghua/awan", 200).await;
    assert_eq!(detail["data"]["release_year"], 2025);
    let list = get(&r, "/api/v1/donghua/awan/episodes", 200).await;
    let episodes = list["data"]["episodes"].as_array().unwrap();
    assert_eq!(episodes.len(), 2);
    assert_eq!(episodes[0]["number"], 1);
    let ep = get(&r, "/api/v1/episodes/awan-episode-1", 200).await;
    assert_eq!(ep["data"]["next_episode"], "awan-episode-2");
    for bad in [
        "search",
        "search?q=%20",
        "home?page=0",
        "home?provider=bad",
        "donghua/a.b",
        "home?url=x",
    ] {
        get(&r, &format!("/api/v1/{bad}"), 400).await;
    }
    get(&r, "/api/v1/donghua/missing", 404).await;
}

struct Broken;
#[async_trait::async_trait]
impl Provider for Broken {
    fn name(&self) -> &'static str {
        "broken"
    }
    async fn fetch(&self, _: &Job) -> Result<Value, Error> {
        Err(Error::Upstream)
    }
}

#[tokio::test]
async fn failure() {
    let r = app(Arc::new(Broken));
    assert_eq!(
        get(&r, "/api/v1/home", 502).await["error"]["code"],
        "PROVIDER_UNAVAILABLE"
    );
    get(&r, "/health", 200).await;
}

#[test]
fn validation() {
    assert!(valid("a-12"));
    assert!(!valid("../"));
    let mut job = Job {
        kind: "home",
        id: String::new(),
        page: 1,
    };
    let key = job.key("test");
    job.page = 2;
    assert_ne!(key, job.key("test"));
    let base = reqwest::Url::parse("https://example.invalid").unwrap();
    assert!(matches!(
        donghuaku::parser::parse("<html></html>", &job, &base),
        Err(Error::Parse)
    ));
}

#[test]
fn openapi_contract() {
    let _: utoipa::openapi::OpenApi =
        serde_json::from_str(include_str!("../openapi.json")).unwrap();
}

#[test]
fn reject_unrecognized_html() {
    let base = reqwest::Url::parse("https://example.invalid/").unwrap();
    for kind in ["detail", "episodes", "episode"] {
        let job = Job {
            kind,
            id: "awan".into(),
            page: 1,
        };
        for html in [
            "<h1>Maintenance</h1>",
            "<form id='loginform'><h1>Episode 1</h1><div class='spe'></div></form>",
        ] {
            assert!(matches!(
                donghuaku::parser::parse(html, &job, &base),
                Err(Error::Parse)
            ));
        }
    }
}

struct Counted(std::sync::atomic::AtomicUsize);

#[async_trait::async_trait]
impl Provider for Counted {
    fn name(&self) -> &'static str {
        "counted"
    }

    async fn fetch(&self, _: &Job) -> Result<Value, Error> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        Ok(serde_json::json!({"items":[]}))
    }
}

#[tokio::test]
async fn simultaneous_misses_share_one_fetch() {
    let source = Arc::new(Counted(std::sync::atomic::AtomicUsize::new(0)));
    let router = app(source.clone());
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let r = router.clone();
        tasks.spawn(async move { get(&r, "/api/v1/home", 200).await });
    }
    let mut misses = 0;
    while let Some(result) = tasks.join_next().await {
        if result.unwrap()["meta"]["cached"] == false {
            misses += 1;
        }
    }
    assert_eq!(misses, 1);
    assert_eq!(source.0.load(std::sync::atomic::Ordering::SeqCst), 1);
}
