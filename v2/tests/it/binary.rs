//! Tests the server's binary: its configuration and its shutdown on `SIGTERM`.
#![cfg(unix)]

use std::{
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use tempfile::TempDir;

const BINARY: &str = env!("CARGO_BIN_EXE_madgrades-api");

/// A gRPC-Web call to `VersionService.GetVersion` over HTTP/1.1, with an empty
/// request.
const GET_VERSION: &[u8] = b"POST /madgrades.v2.VersionService/GetVersion HTTP/1.1\r\n\
    Host: localhost\r\n\
    Content-Type: application/grpc-web+proto\r\n\
    Content-Length: 5\r\n\
    Connection: close\r\n\
    \r\n\
    \0\0\0\0\0";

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

/// The binary, configured with a file in `dir` with `textproto`, without the
/// secrets' variables or a pinned release.
fn binary(dir: &TempDir, textproto: &str) -> Command {
    let config = dir.path().join("config.textproto");
    fs::write(&config, textproto).unwrap();
    let mut command = Command::new(BINARY);
    command
        .env("MADGRADES_CONFIG", config)
        .env_remove("MADGRADES_GITHUB_CLIENT_SECRET")
        .env_remove("MADGRADES_COOKIE_KEY")
        .env_remove("MADGRADES_COURSE_DB_RELEASE");
    command
}

/// `GetVersion`'s answer from the server at `addr` once it has a release
/// open.
fn version_response(server: &mut Child, addr: SocketAddr) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mut stream = connect(server, addr);
        stream.write_all(GET_VERSION).unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        let response = String::from_utf8_lossy(&response).into_owned();
        if !response.contains("grpc-status: 14") || Instant::now() > deadline {
            return response;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn serves_until_sigterm() {
    let addr = unused_addr();
    let dir = TempDir::new().unwrap();
    let version = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(crate::support::write_release(dir.path()));
    let config = format!(
        "listen_address: \"{addr}\"\n\
         api_db_path: {:?}\n\
         course_data {{ dir: {:?} no_updates {{}} }}\n",
        dir.path().join("api.sqlite"),
        dir.path(),
    );
    let mut server = binary(&dir, &config).stderr(Stdio::null()).spawn().unwrap();

    // It serves the release in its data directory once it's open.
    let response = version_response(&mut server, addr);
    assert!(response.contains(version), "{response}");

    let killed = Command::new("kill")
        .args(["-TERM", &server.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    assert!(server.wait().unwrap().success());
}

#[test]
fn serves_the_pinned_release_rather_than_the_newest() {
    let addr = unused_addr();
    let dir = TempDir::new().unwrap();
    let pinned = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(crate::support::write_release(dir.path()));
    let releases = dir.path().join("course-db");
    // A newer release on disk, which the server would serve without the pin.
    thread::sleep(Duration::from_millis(20));
    fs::copy(
        releases.join(format!("{pinned}.sqlite")),
        releases.join("db-newer.sqlite"),
    )
    .unwrap();
    let config = format!(
        "listen_address: \"{addr}\"\n\
         api_db_path: {:?}\n\
         course_data {{ dir: {:?} no_updates {{}} }}\n",
        dir.path().join("api.sqlite"),
        dir.path(),
    );
    let mut server = binary(&dir, &config)
        .env("MADGRADES_COURSE_DB_RELEASE", pinned)
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let response = version_response(&mut server, addr);
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(response.contains(pinned), "{response}");
    assert!(!response.contains("db-newer"), "{response}");
}

#[test]
fn healthcheck_passes_once_the_server_has_course_data() {
    let addr = unused_addr();
    let dir = TempDir::new().unwrap();
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(crate::support::write_release(dir.path()));
    let config = format!(
        "listen_address: \"0.0.0.0:{}\"\n\
         api_db_path: {:?}\n\
         course_data {{ dir: {:?} no_updates {{}} }}\n",
        addr.port(),
        dir.path().join("api.sqlite"),
        dir.path(),
    );

    // Nothing listens yet.
    let output = binary(&dir, &config).arg("healthcheck").output().unwrap();
    assert!(!output.status.success());

    let mut server = binary(&dir, &config).stderr(Stdio::null()).spawn().unwrap();
    let local = SocketAddr::from(([127, 0, 0, 1], addr.port()));
    drop(connect(&mut server, local));
    let output = binary(&dir, &config).arg("healthcheck").output().unwrap();
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn rejects_invalid_config() {
    let dir = TempDir::new().unwrap();
    let output = binary(&dir, r#"listen_address: "localhost""#)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("listen_address is \"localhost\""),
        "{stderr}"
    );
}

#[test]
fn rejects_unknown_fields() {
    let dir = TempDir::new().unwrap();
    let output = binary(&dir, r#"cookie_key: "secret""#).output().unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("field 'cookie_key' not found"), "{stderr}");
    assert!(!stderr.contains("secret\""), "{stderr}");
}

#[test]
fn refuses_to_start_with_a_removed_variable() {
    let dir = TempDir::new().unwrap();
    let config = format!(
        "listen_address: \"{}\"\napi_db_path: {:?}\n",
        unused_addr(),
        dir.path().join("api.sqlite"),
    );
    let output = binary(&dir, &config)
        .env("MADGRADES_BASE_URL", "https://api.example.com")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("MADGRADES_BASE_URL is set, but the server no longer reads it")
            && stderr.contains("it moved to base_uri"),
        "{stderr}"
    );
    assert!(!dir.path().join("api.sqlite").exists());
}

#[test]
fn fails_without_its_config_file() {
    let dir = TempDir::new().unwrap();
    let output = Command::new(BINARY)
        .env("MADGRADES_CONFIG", dir.path().join("missing.textproto"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("couldn't read the configuration file"),
        "{stderr}"
    );
}

#[test]
fn fails_without_api_db() {
    let dir = TempDir::new().unwrap();
    let config = format!(
        "listen_address: \"{}\"\napi_db_path: {:?}\n",
        unused_addr(),
        dir.path().join("missing/api.sqlite"),
    );
    let output = binary(&dir, &config).output().unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("api.sqlite: "), "{stderr}");
}

#[test]
fn refuses_to_start_over_https_without_sign_in() {
    let dir = TempDir::new().unwrap();
    let config = format!(
        "listen_address: \"{}\"\n\
         api_db_path: {:?}\n\
         base_uri: \"https://api.example.com\"\n",
        unused_addr(),
        dir.path().join("api.sqlite"),
    );
    let output = binary(&dir, &config).output().unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("since base_uri is https"), "{stderr}");
    assert!(!dir.path().join("api.sqlite").exists());
}
