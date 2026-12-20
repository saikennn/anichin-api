use super::*;
use axum::{http::Uri, response::Html, routing::get, Router};
use serde_json::json;
use tokio::net::TcpListener;

async fn serve(router: Router) -> (Url, tokio::task::JoinHandle<()>) {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/", socket.local_addr().unwrap())).unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap();
    });
    (url, handle)
}

async fn get_json(client: &Client, base: &Url, path: &str, status: u16) -> Value {
    let response = client.get(base.join(path).unwrap()).send().await.unwrap();
    assert_eq!(response.status().as_u16(), status, "{path}");
    assert_eq!(response.headers()["content-type"], "application/json");
    let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(body["success"], status == 200);
    if status == 200 && path != "/health" {
        assert_eq!(body["meta"]["provider"], "anichin");
        assert!(body["meta"]["cached"].is_boolean());
    }
    body
}

#[tokio::test]
async fn mvp_http_contract() {
    let upstream = Router::new()
        .route(
            "/",
            get(|uri: Uri| async move {
                match uri.query() {
                    None => Html(concat!(
                        include_str!("../fixtures/list.html"),
                        "<a rel='next' href='/page/2/'>Next</a>"
                    )),
                    Some("s=legenda+awan") => Html(include_str!("../fixtures/list.html")),
                    Some("s=kosong") => Html("<div class='no-results'></div>"),
                    _ => Html("<h1>Unexpected query</h1>"),
                }
            }),
        )
        .route(
            "/page/2/",
            get(|| async {
                Html("<article class='bs'><a href='/donghua/laut/'><h2>Laut</h2></a></article>")
            }),
        )
        .route(
            "/donghua/awan/",
            get(|| async { Html(include_str!("../fixtures/detail.html")) }),
        )
        .route(
            "/awan-episode-1/",
            get(|| async { Html(include_str!("../fixtures/one.html")) }),
        )
        .route(
            "/awan-episode-2/",
            get(|| async { Html(include_str!("../fixtures/two.html")) }),
        )
        .route(
            "/donghua/rusak/",
            get(|| async { Html("<h1>Maintenance</h1>") }),
        );
    let (origin, source_task) = serve(upstream).await;
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let adapter = Anichin {
        base: origin.clone(),
        client: client.clone(),
        resume_at: std::sync::Mutex::new(tokio::time::Instant::now()),
    };
    let (base, api_task) = serve(crate::router(crate::service::Service::configured(
        Arc::new(adapter),
        true,
        None,
        60,
    )))
    .await;
    let request = |path: &'static str, status| get_json(&client, &base, path, status);
    assert_eq!(request("/health", 200).await["data"]["status"], "ok");
    let home = request("/api/v1/home?provider=anichin", 200).await;
    assert_eq!(home["data"]["pagination"]["has_next_page"], true);
    assert_eq!(home["data"]["items"][0]["title"], "Legenda Awan");
    let page = request("/api/v1/home?page=2", 200).await;
    assert_eq!(
        page["data"]["pagination"],
        json!({"current_page":2,"has_next_page":false})
    );
    assert_eq!(page["data"]["items"][0]["slug"], "laut");
    assert!(page["data"]["items"][0]["poster"].is_null());
    let results = request("/api/v1/search?q=legenda%20awan", 200).await;
    assert_eq!(results["data"]["items"][0]["slug"], "awan");
    assert_eq!(
        request("/api/v1/search?q=kosong", 200).await["data"]["items"],
        json!([])
    );
    request("/api/v1/search?q=%20", 400).await;
    let detail = request("/api/v1/donghua/awan", 200).await;
    assert_eq!(detail["data"]["release_year"], 2025);
    assert_eq!(detail["data"]["genres"], json!(["Fantasi"]));
    let list = request("/api/v1/donghua/awan/episodes", 200).await;
    assert_eq!(list["data"]["episodes"], detail["data"]["episodes"]);
    assert_eq!(list["data"]["episodes"].as_array().unwrap().len(), 2);
    assert_eq!(list["data"]["episodes"][0]["number"], 1);
    let first = request("/api/v1/episodes/awan-episode-1", 200).await;
    assert_eq!(first["data"]["next_episode"], "awan-episode-2");
    assert_eq!(
        first["data"]["source_url"],
        origin.join("awan-episode-1/").unwrap().to_string()
    );
    let last = request("/api/v1/episodes/awan-episode-2", 200).await;
    assert_eq!(last["data"]["previous_episode"], "awan-episode-1");
    assert!(last["data"]["next_episode"].is_null());
    request("/api/v1/donghua/hilang", 404).await;
    let bad = request("/api/v1/donghua/rusak", 502).await;
    assert_eq!(bad["error"]["code"], "PARSE_ERROR");
    request("/health", 200).await;
    api_task.abort();
    source_task.abort();
}
