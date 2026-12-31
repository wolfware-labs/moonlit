use crate::plugin::resolver::oci::auth::{is_auth_failure, registry_error_message};
use crate::plugin::resolver::{CONNECT_TIMEOUT, READ_TIMEOUT, ResolveError};
use oci_client::client::{ClientConfig, ClientProtocol};
use oci_client::errors::{OciDistributionError, OciErrorCode};
use oci_client::manifest::{OciDescriptor, OciImageManifest};
use oci_client::secrets::RegistryAuth;
use oci_client::{Client, Reference, RegistryOperation};
use std::collections::HashMap;
use std::time::Duration;

pub struct OciClient(Client);

impl OciClient {
  #[must_use]
  pub fn for_registry(registry: &str) -> Self {
    if crate::registry::is_loopback(registry) {
      Self::with_plain_http_for(registry)
    } else {
      Self::with_config(ClientProtocol::default(), CONNECT_TIMEOUT, READ_TIMEOUT)
    }
  }

  #[must_use]
  pub fn with_plain_http_for(registry: &str) -> Self {
    Self::with_config(
      ClientProtocol::HttpsExcept(vec![registry.to_string()]),
      CONNECT_TIMEOUT,
      READ_TIMEOUT,
    )
  }

  #[must_use]
  #[cfg(test)]
  pub fn with_plain_http_and_timeouts(registry: &str, connect: Duration, read: Duration) -> Self {
    Self::with_config(ClientProtocol::HttpsExcept(vec![registry.to_string()]), connect, read)
  }

  fn with_config(protocol: ClientProtocol, connect: Duration, read: Duration) -> Self {
    Self(
      Client::try_from(client_config(protocol, connect, read))
        .expect("the OCI client builds with static timeouts and the default TLS backend"),
    )
  }
}

/// These registries use a separate server for sign-in. Each entry trusts only the listed HTTPS origin.
const SIGN_IN_ORIGINS: [(&str, &str); 2] = [
  ("registry.gitlab.com", "https://gitlab.com"),
  ("registry.digitalocean.com", "https://api.digitalocean.com"),
];

fn trusted_token_origins() -> HashMap<String, Vec<reqwest::Url>> {
  SIGN_IN_ORIGINS
    .iter()
    .map(|(registry, origin)| {
      let origin = reqwest::Url::parse(origin).expect("every sign-in origin is a valid URL");
      ((*registry).to_string(), vec![origin])
    })
    .collect()
}

#[must_use]
pub(crate) fn client_config(protocol: ClientProtocol, connect: Duration, read: Duration) -> ClientConfig {
  ClientConfig {
    protocol,
    connect_timeout: Some(connect),
    read_timeout: Some(read),
    trusted_token_origins: trusted_token_origins(),
    ..Default::default()
  }
}

impl OciClient {
  pub async fn pull_image_manifest(
    &self,
    reference: &Reference,
    auth: &RegistryAuth,
  ) -> Result<(OciImageManifest, String), ResolveError> {
    // A refused sign-in is not final: a public plugin needs none, and the manifest request reports the rest.
    let _ = self.0.auth(reference, auth, RegistryOperation::Pull).await;
    self
      .0
      .pull_image_manifest(reference, auth)
      .await
      .map_err(|e| OciClient::map_oci_error(&e))
  }

  pub async fn pull_blob(&self, reference: &Reference, descriptor: &OciDescriptor) -> Result<Vec<u8>, ResolveError> {
    let mut buf: Vec<u8> = Vec::with_capacity(usize::try_from(descriptor.size).unwrap_or(0));
    self
      .0
      .pull_blob(reference, descriptor, &mut buf)
      .await
      .map_err(|e| OciClient::map_oci_error(&e))?;
    Ok(buf)
  }

  #[must_use]
  fn map_oci_error(err: &OciDistributionError) -> ResolveError {
    let msg = registry_error_message(err);
    if is_auth_failure(err) {
      return ResolveError::Auth(msg);
    }
    match err {
      OciDistributionError::ServerError { code: 404, .. } | OciDistributionError::ImageManifestNotFoundError(_) => {
        ResolveError::NotFound(msg)
      }
      OciDistributionError::RegistryError { code, envelope, .. }
        if envelope.errors.iter().any(|e| match e.code {
          OciErrorCode::ManifestUnknown | OciErrorCode::BlobUnknown | OciErrorCode::NameUnknown | OciErrorCode::NotFound => {
            true
          }
          OciErrorCode::Other(_) => *code == 404,
          _ => false,
        }) =>
      {
        ResolveError::NotFound(msg)
      }
      OciDistributionError::DigestError(_) => ResolveError::DigestMismatch(msg),
      OciDistributionError::RequestError(e) if e.is_connect() || e.is_timeout() || e.is_request() => ResolveError::Network(msg),
      _ => ResolveError::Registry(msg),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::plugin::resolver::tests::stalling_server;

  #[test]
  fn client_config_trusts_the_sign_in_server_of_registries_that_use_another_one() {
    let config = client_config(ClientProtocol::default(), CONNECT_TIMEOUT, READ_TIMEOUT);
    let origins = |registry: &str| -> Vec<&str> {
      config
        .trusted_token_origins
        .get(registry)
        .into_iter()
        .flatten()
        .map(reqwest::Url::as_str)
        .collect()
    };
    assert_eq!(origins("registry.gitlab.com"), ["https://gitlab.com/"]);
    assert_eq!(origins("registry.digitalocean.com"), ["https://api.digitalocean.com/"]);
    assert_eq!(config.trusted_token_origins.len(), 2);
  }

  #[test]
  fn client_config_sets_both_timeouts() {
    let config = client_config(ClientProtocol::default(), CONNECT_TIMEOUT, READ_TIMEOUT);
    assert_eq!(config.connect_timeout, Some(CONNECT_TIMEOUT));
    assert_eq!(config.read_timeout, Some(READ_TIMEOUT));
  }

  #[tokio::test]
  async fn a_request_that_cannot_be_built_is_a_registry_error() {
    let err = reqwest::Client::new().get("not a url").send().await.unwrap_err();
    assert!(!err.is_connect() && !err.is_timeout() && !err.is_request());
    let mapped = OciClient::map_oci_error(&OciDistributionError::RequestError(err));
    assert!(matches!(mapped, ResolveError::Registry(_)), "got: {mapped:?}");
  }

  #[tokio::test]
  async fn a_body_that_times_out_is_a_network_error() {
    let addr = stalling_server(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n").await;
    let client = reqwest::Client::builder().timeout(Duration::from_secs(60)).build().unwrap();
    let response = client.get(format!("http://{addr}/")).send().await.unwrap();
    // The headers are in, so the paused clock jumps straight to the timeout.
    tokio::time::pause();
    let err = response.bytes().await.unwrap_err();
    assert!(err.is_timeout() && !err.is_connect() && !err.is_request());
    let mapped = OciClient::map_oci_error(&OciDistributionError::RequestError(err));
    assert!(matches!(mapped, ResolveError::Network(_)), "got: {mapped:?}");
  }
}
