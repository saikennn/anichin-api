use super::*;
use axum::{
    http::StatusCode,
    response::{Html, IntoResponse, Response},
    routing::get,
    Router,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::{net::TcpListener, task::JoinHandle, time::Instant};

struct Mock {
    provider: Anichin,
    calls: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl Drop for Mock {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn mock(reply: fn(usize) -> Response) -> Mock {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let router = Router::new().route(
        "/",
        get(move || {
            let index = counter.fetch_add(1, Ordering::SeqCst);
            async move { reply(index) }
        }),
    );
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = Url::parse(&format!("http://{}/", socket.local_addr().unwrap())).unwrap();
    let task = tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap();
    });
    let provider = Anichin {
        base,
        client: Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap(),
        resume_at: std::sync::Mutex::new(Instant::now()),
    };
    Mock {
        provider,
        calls,
        task,
    }
}

fn home() -> Job {
    Job {
        kind: "home",
        id: String::new(),
        page: 1,
    }
}

#[tokio::test]
async fn temporary_failure_recovers() {
    let server = mock(|index| {
        if index == 0 {
            StatusCode::BAD_GATEWAY.into_response()
        } else {
            Html(include_str!("../fixtures/list.html")).into_response()
        }
    })
    .await;
    let result = server.provider.fetch(&home()).await.unwrap();
    assert_eq!(result["items"][0]["slug"], "awan");
    assert_eq!(server.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn retries_stop_after_three_attempts() {
    let server = mock(|_| StatusCode::GATEWAY_TIMEOUT.into_response()).await;
    assert!(matches!(
        server.provider.fetch(&home()).await,
        Err(Error::Timeout)
    ));
    assert_eq!(server.calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn throttling_is_shared_across_queries() {
    let server =
        mock(|_| (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "120")]).into_response()).await;
    assert!(matches!(
        server.provider.fetch(&home()).await,
        Err(Error::Busy)
    ));
    let search = Job {
        kind: "search",
        id: "awan".into(),
        page: 1,
    };
    assert!(matches!(
        server.provider.fetch(&search).await,
        Err(Error::Busy)
    ));
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn retry_after_on_maintenance_stops_retries() {
    let server =
        mock(|_| (StatusCode::SERVICE_UNAVAILABLE, [("retry-after", "20")]).into_response()).await;
    assert!(matches!(
        server.provider.fetch(&home()).await,
        Err(Error::Busy)
    ));
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    *server.provider.resume_at.lock().unwrap() = Instant::now();
    assert!(matches!(
        server.provider.fetch(&home()).await,
        Err(Error::Busy)
    ));
    assert_eq!(server.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn reject_non_html_and_excessive_payloads() {
    let wrong = mock(|_| include_str!("../fixtures/list.html").into_response()).await;
    assert!(matches!(
        wrong.provider.fetch(&home()).await,
        Err(Error::Parse)
    ));
    let large = mock(|_| Html("x".repeat(MAX_HTML_BYTES + 1)).into_response()).await;
    assert!(matches!(
        large.provider.fetch(&home()).await,
        Err(Error::Upstream)
    ));
}

#[tokio::test]
async fn redirect_is_not_followed() {
    let server = mock(|_| (StatusCode::FOUND, [("location", "/")]).into_response()).await;
    assert!(matches!(
        server.provider.fetch(&home()).await,
        Err(Error::Upstream)
    ));
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn retry_after_formats() {
    assert_eq!(retry_seconds(" 42 "), Some(42));
    assert_eq!(retry_seconds("Sun, 06 Nov 1994 08:49:37 GMT"), Some(0));
    assert_eq!(retry_seconds("invalid"), None);
}

#[tokio::test]
async fn timeout_during_body_read() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = Url::parse(&format!("http://{}/", socket.local_addr().unwrap())).unwrap();
    let task = tokio::spawn(async move {
        let (mut stream, _) = socket.accept().await.unwrap();
        let mut buf = [0; 4096];
        let _ = stream.read(&mut buf).await.unwrap();
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 100\r\n\r\n<html>",
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    });
    let provider = Anichin {
        base,
        client: Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(750))
            .build()
            .unwrap(),
        resume_at: std::sync::Mutex::new(Instant::now()),
    };
    let result = provider.fetch(&home()).await;
    task.abort();
    assert!(matches!(result, Err(Error::Timeout)));
}

#[tokio::test]
async fn forbidden_is_not_retried() {
    let server = mock(|_| StatusCode::FORBIDDEN.into_response()).await;
    assert!(matches!(
        server.provider.fetch(&home()).await,
        Err(Error::Denied)
    ));
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
}
