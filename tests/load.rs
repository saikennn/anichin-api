use donghuaku::fixture_benchmark;
use serde_json::Value;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, task::JoinSet};

async fn sample(client: reqwest::Client, url: String, cached: bool) -> Duration {
    let start = Instant::now();
    let response = client.get(url).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let bytes = response.bytes().await.unwrap();
    let elapsed = start.elapsed();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["meta"]["provider"], "fixture");
    assert_eq!(body["meta"]["cached"], cached);
    assert_eq!(body["data"]["items"][0]["slug"], "awan");
    elapsed
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Run separately using cargo test --release --test load -- --ignored --nocapture"]
async fn local_fixture_load() {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    for cache in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/api/v1/home", listener.local_addr().unwrap());
        let router = fixture_benchmark(cache);
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        sample(client.clone(), url.clone(), false).await;
        for users in [10, 50, 100] {
            let mut times = Vec::new();
            for _ in 0..5 {
                let mut tasks = JoinSet::new();
                let start = Arc::new(tokio::sync::Barrier::new(users));
                for _ in 0..users {
                    let barrier = start.clone();
                    let connection = client.clone();
                    let endpoint = url.clone();
                    tasks.spawn(async move {
                        barrier.wait().await;
                        sample(connection, endpoint, cache).await
                    });
                }
                while let Some(item) = tasks.join_next().await {
                    times.push(item.unwrap());
                }
            }
            times.sort_unstable();
            let p95 = times[(times.len() * 95).div_ceil(100) - 1].as_secs_f64() * 1000.0;
            let target = if cache { 100.0 } else { 3000.0 };
            println!(
                "fixture cache={cache} clients={users} n={} p95_ms={p95:.2} below_target={}",
                times.len(),
                p95 < target
            );
        }
        server.abort();
        let _ = server.await;
    }
}
