//! Tests serving the API over a socket.

use std::time::Duration;

use madgrades_api::{AppState, Config, config::Backups};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
};

#[tokio::test]
async fn serves_until_shutdown() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let dir = TempDir::new().unwrap();
    let config = Config {
        addr,
        data_version: "v2026.1".to_owned(),
        api_db: dir.path().join("api.sqlite"),
        backups: Some(Backups {
            dir: dir.path().join("backups"),
            kept: 2,
        }),
        ..Config::from_vars(|_| None).unwrap()
    };
    let (shutdown, shutdown_received) = oneshot::channel::<()>();
    let server = tokio::spawn(madgrades_api::serve(
        listener,
        AppState::new(&config).unwrap(),
        async {
            shutdown_received.await.ok();
        },
    ));

    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(b"GET /v2/version HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert!(
        response.ends_with(r#"{"name":"version","dataVersion":"v2026.1"}"#),
        "{response}"
    );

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
