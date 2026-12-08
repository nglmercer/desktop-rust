use desktop_bridge::start;
use desktop_core::Registry;
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

#[tokio::test]
#[cfg(not(feature = "embedded-ui"))]
async fn browser_entry_reports_unavailable_without_exposing_the_desktop_bundle() {
    let directory =
        std::env::temp_dir().join(format!("desktop-lifecycle-{}", uuid::Uuid::new_v4()));
    let server = start(None, Registry::new(directory.join("registry.json")), 0)
        .await
        .unwrap();
    let address = server.session_url().split('/').nth(2).unwrap();
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!("GET / HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let response = String::from_utf8(response).unwrap();
    assert!(response.starts_with("HTTP/1.1 503"));
    assert!(response.contains("browser frontend is not available"));
    assert!(response.contains("cache-control: no-store"));
    server.shutdown().await.unwrap();
    if directory.exists() {
        std::fs::remove_dir_all(directory).unwrap();
    }
}

#[tokio::test]
#[cfg(feature = "embedded-ui")]
async fn embedded_frontend_serves_only_bundled_assets_and_describes_resources() {
    async fn get(address: &str, host: &str, path: &str) -> Vec<u8> {
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(
                format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        response
    }
    let directory = std::env::temp_dir().join(format!("desktop-frontend-{}", uuid::Uuid::new_v4()));
    let server = start(None, Registry::new(directory.join("registry.json")), 0)
        .await
        .unwrap();
    let address = server.session_url().split('/').nth(2).unwrap();
    let index = String::from_utf8(get(address, address, "/").await).unwrap();
    assert!(index.starts_with("HTTP/1.1 200"));
    assert!(index.contains("content-type: text/html; charset=utf-8"));
    assert!(index.contains("cache-control: no-store"));
    assert!(index.contains("x-content-type-options: nosniff"));
    assert!(index.contains("frame-ancestors 'none'"));
    assert!(index.contains("desktop-app-container"));
    let start = index.find("assets/index-").expect("missing Vite entry");
    let relative = index[start..].split('"').next().unwrap();
    let script = get(address, address, &format!("/{relative}")).await;
    assert!(script.starts_with(b"HTTP/1.1 200"));
    assert!(
        script
            .windows(b"content-type: text/javascript; charset=utf-8".len())
            .any(|w| w == b"content-type: text/javascript; charset=utf-8")
    );
    let metadata =
        String::from_utf8(get(address, address, "/__bundle?path=index.html").await).unwrap();
    assert!(metadata.starts_with("HTTP/1.1 200"));
    assert!(metadata.contains("\"kind\":\"file\""));
    let traversal =
        String::from_utf8(get(address, address, "/__bundle?path=%2e%2e%2fCargo.toml").await)
            .unwrap();
    assert!(traversal.ends_with("null"));
    let missing = String::from_utf8(get(address, address, "/does-not-exist").await).unwrap();
    assert!(missing.starts_with("HTTP/1.1 404"));
    let bad_host = String::from_utf8(get(address, "attacker.invalid", "/").await).unwrap();
    assert!(bad_host.starts_with("HTTP/1.1 403"));
    server.shutdown().await.unwrap();
    if directory.exists() {
        std::fs::remove_dir_all(directory).unwrap();
    }
}

#[tokio::test]
async fn shutdown_closes_authenticated_and_unauthenticated_sessions_and_releases_port() {
    let directory =
        std::env::temp_dir().join(format!("desktop-lifecycle-{}", uuid::Uuid::new_v4()));
    let server = start(None, Registry::new(directory.join("registry.json")), 0)
        .await
        .unwrap();
    let url = server.session_url();
    let (http_url, token) = url.split_once("/#token=").unwrap();
    let address = http_url.strip_prefix("http://").unwrap().to_owned();
    let mut request = format!("ws://{address}/ws").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Origin", http_url.parse().unwrap());
    let (mut authenticated, _) = connect_async(request.clone()).await.unwrap();
    authenticated
        .send(Message::text(
            serde_json::json!({"token":token}).to_string(),
        ))
        .await
        .unwrap();
    let ready = authenticated
        .next()
        .await
        .unwrap()
        .unwrap()
        .into_text()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&ready).unwrap()["ready"],
        true
    );
    let (mut unauthenticated, _) = connect_async(request).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), server.shutdown())
        .await
        .unwrap()
        .unwrap();
    for socket in [&mut authenticated, &mut unauthenticated] {
        let closed = tokio::time::timeout(Duration::from_secs(2), socket.next())
            .await
            .unwrap();
        assert!(!matches!(closed, Some(Ok(Message::Text(_)))));
    }
    assert!(TcpStream::connect(&address).await.is_err());
    // The listener port is immediately reusable after orderly shutdown.
    let rebound = tokio::net::TcpListener::bind(&address).await.unwrap();
    drop(rebound);
    if directory.exists() {
        std::fs::remove_dir_all(directory).unwrap();
    }
}

#[tokio::test]
async fn dropping_handle_stops_listener_without_ctrl_c() {
    let directory =
        std::env::temp_dir().join(format!("desktop-lifecycle-{}", uuid::Uuid::new_v4()));
    let server = start(None, Registry::new(directory.join("registry.json")), 0)
        .await
        .unwrap();
    let address = server
        .session_url()
        .strip_prefix("http://")
        .unwrap()
        .split('/')
        .next()
        .unwrap()
        .to_owned();
    drop(server);
    tokio::time::timeout(Duration::from_secs(10), async {
        while TcpStream::connect(&address).await.is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    if directory.exists() {
        std::fs::remove_dir_all(directory).unwrap();
    }
}

#[tokio::test]
async fn websocket_accepts_missing_origin_and_rejects_wrong_origin() {
    let directory =
        std::env::temp_dir().join(format!("desktop-lifecycle-{}", uuid::Uuid::new_v4()));
    let server = start(None, Registry::new(directory.join("registry.json")), 0)
        .await
        .unwrap();
    let url = server.session_url();
    let (http_url, _token) = url.split_once("/#token=").unwrap();
    let address = http_url.strip_prefix("http://").unwrap().to_owned();
    let request = format!("ws://{address}/ws").into_client_request().unwrap();
    connect_async(request).await.unwrap();

    let mut wrong = format!("ws://{address}/ws").into_client_request().unwrap();
    wrong
        .headers_mut()
        .insert("Origin", "http://attacker.invalid".parse().unwrap());
    match connect_async(wrong).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            assert_eq!(response.status(), 403)
        }
        _ => panic!("wrong websocket origin was accepted"),
    }
    server.shutdown().await.unwrap();
    if directory.exists() {
        std::fs::remove_dir_all(directory).unwrap();
    }
}

#[tokio::test]
async fn unauthenticated_connections_are_bounded_and_shutdown_drains_them() {
    let directory =
        std::env::temp_dir().join(format!("desktop-lifecycle-{}", uuid::Uuid::new_v4()));
    let server = start(None, Registry::new(directory.join("registry.json")), 0)
        .await
        .unwrap();
    let url = server.session_url().split("/#token=").next().unwrap();
    let mut request = url.replacen("http://", "ws://", 1).to_owned();
    request.push_str("/ws");
    let mut request = request.into_client_request().unwrap();
    request.headers_mut().insert("Origin", url.parse().unwrap());
    let mut sockets = Vec::new();
    for _ in 0..16 {
        sockets.push(connect_async(request.clone()).await.unwrap().0);
    }
    match connect_async(request).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            assert_eq!(response.status(), 429)
        }
        _ => panic!("unbounded unauthenticated connections"),
    }
    tokio::time::timeout(Duration::from_secs(2), server.shutdown())
        .await
        .unwrap()
        .unwrap();
    drop(sockets);
    if directory.exists() {
        std::fs::remove_dir_all(directory).unwrap();
    }
}

#[test]
fn websocket_keychain_round_trip_uses_the_registry_scoped_secret_store() {
    // Mirror the CLI server's large worker stack: websocket operations poll the
    // intentionally large typed application future.
    let worker = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(websocket_keychain_round_trip_inner())
        })
        .unwrap();
    worker.join().unwrap()
}

async fn websocket_keychain_round_trip_inner() {
    let directory = std::env::temp_dir().join(format!("desktop-keychain-{}", uuid::Uuid::new_v4()));
    let server = start(None, Registry::new(directory.join("registry.json")), 0)
        .await
        .unwrap();
    let url = server.session_url();
    let (http_url, token) = url.split_once("/#token=").unwrap();
    let address = http_url.strip_prefix("http://").unwrap().to_owned();
    let mut request = format!("ws://{address}/ws").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Origin", http_url.parse().unwrap());
    let (mut socket, _) = connect_async(request).await.unwrap();
    socket
        .send(Message::text(
            serde_json::json!({"token":token}).to_string(),
        ))
        .await
        .unwrap();
    let _ready = socket.next().await.unwrap().unwrap();

    let service = format!("desktop-bridge-test-{}", uuid::Uuid::new_v4());
    let secret = format!("synthetic-secret-{}", uuid::Uuid::new_v4());
    let call = |id: u64, method: &str, extra: serde_json::Value| {
        let mut payload = serde_json::json!({"id": id, "method": method});
        payload
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        payload.to_string()
    };
    macro_rules! reply {
        ($text:expr) => {{
            socket.send(Message::text($text)).await.unwrap();
            let response = socket.next().await.unwrap().unwrap().into_text().unwrap();
            serde_json::from_str::<serde_json::Value>(&response).unwrap()
        }};
    }

    let set = reply!(call(
        1,
        "keychain_set",
        serde_json::json!({"service":service,"account":"alice","password":secret}),
    ));
    assert_eq!(set, serde_json::json!({"id":1,"result":null}));
    let get = reply!(call(
        2,
        "keychain_get",
        serde_json::json!({"service":service,"account":"alice"}),
    ));
    assert_eq!(get["id"], 2);
    assert_eq!(get["result"], secret);
    let delete = reply!(call(
        3,
        "keychain_delete",
        serde_json::json!({"service":service,"account":"alice"}),
    ));
    assert_eq!(delete, serde_json::json!({"id":3,"result":true}));
    let missing = reply!(call(
        4,
        "keychain_get",
        serde_json::json!({"service":service,"account":"alice"}),
    ));
    assert_eq!(missing, serde_json::json!({"id":4,"result":null}));

    server.shutdown().await.unwrap();
    if directory.exists() {
        std::fs::remove_dir_all(directory).unwrap();
    }
}
