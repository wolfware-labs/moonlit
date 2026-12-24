//! Which servers a plugin reaches over HTTPS, through the real binary.

#[path = "support/isolated.rs"]
mod isolated;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;

use assert_cmd::assert::Assert;
use predicates::str::contains;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use tempfile::tempdir;

#[cfg(target_os = "linux")]
const AUTHORITY: &str = include_str!("fixtures/tls/authority.pem");

fn answer(mut stream: impl Read + Write) -> std::io::Result<()> {
  let mut request = BufReader::new(&mut stream);
  let mut line = String::new();
  while request.read_line(&mut line)? > 2 {
    line.clear();
  }
  stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")?;
  stream.flush()
}

/// Serves `localhost` with a certificate that `AUTHORITY` signed.
fn https_server() -> u16 {
  let certificate = CertificateDer::from(include_bytes!("fixtures/tls/localhost.der").as_slice());
  let key = PrivateKeyDer::try_from(include_bytes!("fixtures/tls/localhost.key.der").as_slice()).unwrap();
  let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![certificate], key)
    .unwrap();
  let config = Arc::new(config);
  let listener = TcpListener::bind("127.0.0.1:0").unwrap();
  let port = listener.local_addr().unwrap().port();
  std::thread::spawn(move || {
    for stream in listener.incoming() {
      let connection = ServerConnection::new(config.clone()).unwrap();
      let mut stream = StreamOwned::new(connection, stream.unwrap());
      // A client that refuses the certificate ends the connection, which is no failure of this server. One that got its
      // answer reports an error if the connection closes without a TLS goodbye.
      if answer(&mut stream).is_ok() {
        stream.conn.send_close_notify();
        _ = stream.flush();
      }
    }
  });
  port
}

/// Runs a pipeline whose only step sends a GET request to `host`. `authorities` is the PEM text that replaces the
/// machine's certificate authorities, which only Linux reads from a file it is told.
fn get(scheme: &str, host: &str, port: u16, authorities: Option<&str>) -> Assert {
  let dir = tempdir().unwrap();
  let wasm = Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("../engine/tests/fixtures/test_plugin.wasm")
    .canonicalize()
    .unwrap();
  let release = dir.path().join("release.yml");
  let yaml = format!(
    r"
name: demo
plugins:
  - name: tp
    url: file://{}
    permissions:
      network: [localhost, 127.0.0.1, api.example.com]
stages:
  build:
    - name: get
      run: tp.http-get
      config:
        scheme: {scheme}
        authority: {host}:{port}
",
    wasm.display()
  );
  std::fs::write(&release, yaml).unwrap();
  let mut moonlit = isolated::moonlit();
  if let Some(pem) = authorities {
    let file = dir.path().join("authorities.pem");
    std::fs::write(&file, pem).unwrap();
    moonlit.env("SSL_CERT_FILE", file).env_remove("SSL_CERT_DIR");
  }
  moonlit.args(["run", "--output", "plain", "-f"]).arg(release).assert()
}

#[test]
fn refuses_a_server_whose_authority_the_machine_does_not_trust() {
  get("https", "localhost", https_server(), None)
    .code(4)
    .stderr(contains("TlsCertificateError"));
}

#[cfg(target_os = "linux")]
#[test]
fn reaches_a_server_whose_authority_the_machine_trusts() {
  get("https", "localhost", https_server(), Some(AUTHORITY)).success();
}

#[cfg(target_os = "linux")]
#[test]
fn refuses_a_trusted_certificate_for_another_host_name() {
  get("https", "127.0.0.1", https_server(), Some(AUTHORITY))
    .code(4)
    .stderr(contains("TlsCertificateError"));
}

#[cfg(target_os = "linux")]
#[test]
fn says_why_https_fails_on_a_machine_without_authorities() {
  let unused_port = 1;
  get("https", "localhost", unused_port, Some(""))
    .code(4)
    .stderr(contains("cannot verify HTTPS servers on this machine"));
}

#[cfg(target_os = "linux")]
#[test]
fn plain_http_works_on_a_machine_without_authorities() {
  let listener = TcpListener::bind("127.0.0.1:0").unwrap();
  let port = listener.local_addr().unwrap().port();
  std::thread::spawn(move || {
    for stream in listener.incoming() {
      // Another program on the machine may connect too, so its connection must not end the server.
      _ = answer(stream.unwrap());
    }
  });
  get("http", "localhost", port, Some("")).success();
}
