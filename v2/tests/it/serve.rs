//! Tests serving the API over a socket.

use std::{io, net::SocketAddr, path::Path, time::Duration};

use madgrades_api::{
    AppState, Config,
    config::{Backups, ReleasePin, Updates},
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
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

/// Starts a server on the release in `dir`, and returns its address, what
/// tells it to stop and its task.
async fn start(dir: &Path) -> (SocketAddr, oneshot::Sender<()>, JoinHandle<io::Result<()>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let config = Config {
        addr,
        updates: Updates {
            data_dir: dir.to_owned(),
            interval: None,
            github_token: None,
            pin: ReleasePin::Latest,
        },
        api_db: dir.join("api.sqlite"),
        backups: Some(Backups {
            dir: dir.join("backups"),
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
    (addr, shutdown, server)
}

/// A client that sends half a request and then nothing can't hold a server
/// that is told to stop.
#[tokio::test]
async fn stops_despite_a_silent_client() {
    let dir = TempDir::new().unwrap();
    crate::support::write_release(dir.path()).await;
    let (addr, shutdown, server) = start(dir.path()).await;
    let mut client = TcpStream::connect(addr).await.unwrap();
    client.write_all(&GET_VERSION[..40]).await.unwrap();
    // A whole call on a later connection: the server has the first by then.
    let mut other = TcpStream::connect(addr).await.unwrap();
    other.write_all(GET_VERSION).await.unwrap();
    other.read_to_end(&mut Vec::new()).await.unwrap();

    shutdown.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("the server stops")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn serves_until_shutdown() {
    let dir = TempDir::new().unwrap();
    let version = crate::support::write_release(dir.path()).await;
    let (addr, shutdown, server) = start(dir.path()).await;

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
