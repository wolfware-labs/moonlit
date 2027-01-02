use crate::https;
use crate::plugin::resolver::oci::error_class::{
  ErrorClass, error_class, failure_cause, refused_login_status, registry_error_message,
};
use crate::plugin::resolver::{CONNECT_TIMEOUT, READ_TIMEOUT, ResolveError};
use oci_client::client::{ClientConfig, ClientProtocol};
use oci_client::errors::OciDistributionError;
use oci_client::manifest::{OciDescriptor, OciImageManifest};
use oci_client::secrets::RegistryAuth;
use oci_client::{Client, Reference, RegistryOperation};
use std::collections::HashMap;
use std::time::Duration;

pub struct OciClient {
  client: Client,
  refused_login: Option<u16>,
}

impl OciClient {
  pub fn for_registry(registry: &str) -> Result<Self, ResolveError> {
    if crate::registry::is_loopback(registry) {
      Self::with_plain_http_for(registry)
    } else {
      Self::with_config(ClientProtocol::default(), CONNECT_TIMEOUT, READ_TIMEOUT)
    }
  }

  pub fn with_plain_http_for(registry: &str) -> Result<Self, ResolveError> {
    Self::with_config(
      ClientProtocol::HttpsExcept(vec![registry.to_string()]),
      CONNECT_TIMEOUT,
      READ_TIMEOUT,
    )
  }

  #[cfg(test)]
  pub fn with_plain_http_and_timeouts(registry: &str, connect: Duration, read: Duration) -> Result<Self, ResolveError> {
    Self::with_config(ClientProtocol::HttpsExcept(vec![registry.to_string()]), connect, read)
  }

  fn with_config(protocol: ClientProtocol, connect: Duration, read: Duration) -> Result<Self, ResolveError> {
    Client::try_from(client_config(protocol, connect, read))
      .map(|client| Self {
        client,
        refused_login: None,
      })
      .map_err(|e| ResolveError::Network(https::unavailable(&e)))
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
    &mut self,
    reference: &Reference,
    auth: &RegistryAuth,
  ) -> Result<(OciImageManifest, String), ResolveError> {
    // A failed sign-in is not final. Report it only if the registry then refuses the request.
    let mut sign_in = self.sign_in(reference, auth).await.err();
    self.refused_login = match auth {
      RegistryAuth::Anonymous => None,
      RegistryAuth::Basic(..) | RegistryAuth::Bearer(_) => sign_in.as_ref().and_then(refused_login_status),
    };
    if self.refused_login.is_some() {
      sign_in = self.sign_in(reference, &RegistryAuth::Anonymous).await.err();
    }
    self
      .client
      .pull_image_manifest(reference, auth)
      .await
      .map_err(|e| self.map_oci_error(reference, failure_cause(sign_in.as_ref(), &e)))
  }

  async fn sign_in(&self, reference: &Reference, auth: &RegistryAuth) -> Result<(), OciDistributionError> {
    self.client.auth(reference, auth, RegistryOperation::Pull).await.map(drop)
  }

  pub async fn pull_blob(&self, reference: &Reference, descriptor: &OciDescriptor) -> Result<Vec<u8>, ResolveError> {
    let mut buf: Vec<u8> = Vec::with_capacity(usize::try_from(descriptor.size).unwrap_or(0));
    self
      .client
      .pull_blob(reference, descriptor, &mut buf)
      .await
      .map_err(|e| self.map_oci_error(reference, &e))?;
    Ok(buf)
  }

  #[must_use]
  fn map_oci_error(&self, reference: &Reference, err: &OciDistributionError) -> ResolveError {
    let mut msg = registry_error_message(err);
    if let Some(status) = self.refused_login {
      let registry = reference.registry();
      msg = format!("{registry} refused the stored login (HTTP {status}), and the pull without it failed: {msg}");
    }
    match error_class(err) {
      ErrorClass::Auth => ResolveError::Auth(msg),
      ErrorClass::NotFound => ResolveError::NotFound(msg),
      ErrorClass::DigestMismatch => ResolveError::DigestMismatch(msg),
      ErrorClass::Network => ResolveError::Network(msg),
      ErrorClass::Registry => ResolveError::Registry(msg),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::plugin::resolver::tests::{CUT_REPLY, closing_server};

  #[tokio::test]
  async fn a_connection_dropped_before_or_during_the_answer_is_a_network_error() {
    let descriptor = OciDescriptor {
      digest: format!("sha256:{}", "0".repeat(64)),
      size: 100,
      ..OciDescriptor::default()
    };
    for reply in [b"".as_slice(), CUT_REPLY] {
      let host = closing_server(reply).await.to_string();
      let mut client = OciClient::with_plain_http_for(&host).unwrap();
      let reference = format!("{host}/w/plugin:1.0.0").parse().unwrap();
      let manifest = client
        .pull_image_manifest(&reference, &RegistryAuth::Anonymous)
        .await
        .unwrap_err();
      let layer = client.pull_blob(&reference, &descriptor).await.unwrap_err();
      assert!(
        matches!((&manifest, &layer), (ResolveError::Network(_), ResolveError::Network(_))),
        "reply {:?}, manifest {manifest:?}, layer {layer:?}",
        std::str::from_utf8(reply).unwrap()
      );
    }
  }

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
}
