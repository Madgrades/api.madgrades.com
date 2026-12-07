//! Tests the server's binary: its configuration and its shutdown on `SIGTERM`.
#![cfg(unix)]

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use tempfile::TempDir;

const BINARY: &str = env!("CARGO_BIN_EXE_madgrades-api");

fn unused_addr() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

fn connect(server: &mut Child, addr: SocketAddr) -> TcpStream {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(stream) = TcpStream::connect(addr) {
            return stream;
        }
        assert!(
            server.try_wait().unwrap().is_none(),
            "the server exited early"
        );
        assert!(Instant::now() < deadline, "the server didn't start");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn serves_until_sigterm() {
    let addr = unused_addr();
    let dir = TempDir::new().unwrap();
    let mut server = Command::new(BINARY)
        .env("MADGRADES_ADDR", addr.to_string())
        .env("MADGRADES_API_DB", dir.path().join("api.sqlite"))
        .env("MADGRADES_DATA_VERSION", "v2026.1")
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let mut stream = connect(&mut server, addr);
    stream
        .write_all(b"GET /v2/version HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(
        response.ends_with(r#"{"name":"version","dataVersion":"v2026.1"}"#),
        "{response}"
    );

    let killed = Command::new("kill")
        .args(["-TERM", &server.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    assert!(server.wait().unwrap().success());
}

#[test]
fn rejects_invalid_config() {
    let output = Command::new(BINARY)
        .env("MADGRADES_ADDR", "localhost")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("MADGRADES_ADDR is \"localhost\""),
        "{stderr}"
    );
}

#[test]
fn fails_without_api_db() {
    let dir = TempDir::new().unwrap();
    let output = Command::new(BINARY)
        .env("MADGRADES_ADDR", unused_addr().to_string())
        .env("MADGRADES_API_DB", dir.path().join("missing/api.sqlite"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("api.sqlite: "), "{stderr}");
}

#[test]
fn refuses_to_start_over_https_without_sign_in() {
    let dir = TempDir::new().unwrap();
    let output = Command::new(BINARY)
        .env("MADGRADES_ADDR", unused_addr().to_string())
        .env("MADGRADES_API_DB", dir.path().join("api.sqlite"))
        .env("MADGRADES_BASE_URL", "https://api.example.com")
        .env_remove("MADGRADES_GITHUB_CLIENT_ID")
        .env_remove("MADGRADES_GITHUB_CLIENT_SECRET")
        .env_remove("MADGRADES_COOKIE_KEY")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("since MADGRADES_BASE_URL is https"),
        "{stderr}"
    );
    assert!(!dir.path().join("api.sqlite").exists());
}
