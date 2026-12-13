//! Tests serving the API over a socket.

use std::time::Duration;

use madgrades_api::{
    AppState, Config,
    config::{Backups, ReleasePin, Updates},
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
};

/// A gRPC-Web call to `VersionService.GetVersion` over HTTP/1.1, with an empty
/// request.
const GET_VERSION: &[u8] = b"POST /madgrades.v2.VersionService/GetVersion HTTP/1.1\r\n\
    Host: localhost\r\n\
    Content-Type: application/grpc-web+proto\r\n\
    Content-Length: 5\r\n\
    Connection: close\r\n\
    \r\n\
    \0\0\0\0\0";

#[tokio::test]
async fn serves_until_shutdown() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let dir = TempDir::new().unwrap();
    let version = crate::support::write_release(dir.path()).await;
    let config = Config {
        addr,
        updates: Updates {
            data_dir: dir.path().to_owned(),
            interval: None,
            github_token: None,
            pin: ReleasePin::Latest,
        },
        api_db: dir.path().join("api.sqlite"),
        backups: Some(Backups {
            dir: dir.path().join("backups"),
            kept: 2,
        }),
        ..Config::default()
    };
    let (shutdown, shutdown_received) = oneshot::channel::<()>();
    let server = tokio::spawn(madgrades_api::serve(
        listener,
        AppState::new(&config).await.unwrap(),
        async {
            let _ = shutdown_received.await;
        },
    ));

    // It serves the release in its data directory once it's open.
    let get_version = async || {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(GET_VERSION).await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        String::from_utf8_lossy(&response).into_owned()
    };
    let mut response = get_version().await;
    for _ in 0..500 {
        if !response.contains("grpc-status: 14") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        response = get_version().await;
    }
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert!(response.contains(version), "{response}");
    assert!(response.contains("grpc-status:0"), "{response}");

    // It backs up when it starts. Only whole backups count, since a backup
    // in progress also has a partial file and its journal.
    let backups = dir.path().join("backups");
    let count = || {
        let Ok(entries) = backups.read_dir() else {
            return 0;
        };
        entries
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                let name = name.to_str().unwrap();
                name.starts_with("api-") && name.ends_with(".sqlite")
            })
            .count()
    };
    for _ in 0..500 {
        if count() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(count(), 1);

    shutdown.send(()).unwrap();
    server.await.unwrap().unwrap();
}
