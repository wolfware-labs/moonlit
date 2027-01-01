use crate::https;
use crate::plugin::artifact::{PluginArtifact, PluginArtifactMetadata};
use crate::plugin::publish::error::PublishError;
use crate::plugin::resolver::oci::auth::resolve_auth;
use crate::plugin::resolver::oci::client::client_config;
use crate::plugin::resolver::oci::error_class::{ErrorClass, error_class, failure_cause, registry_error_message};
use crate::plugin::resolver::{CONNECT_TIMEOUT, READ_TIMEOUT};
use oci_client::client::{ClientConfig, ClientProtocol, PushResponse};
use oci_client::secrets::RegistryAuth;
use oci_client::{Client, Reference, RegistryOperation};
use std::path::Path;

#[allow(async_fn_in_trait)]
pub trait PushClient {
  async fn push(
    &self,
    reference: &Reference,
    auth: &RegistryAuth,
    artifact: &PluginArtifact,
  ) -> Result<PushResponse, PublishError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishOutcome {
  pub reference: String,
  pub digest: String,
  pub size: u64,
}

pub struct OciPushClient(Client);

pub fn new_push_client() -> Result<OciPushClient, PublishError> {
  OciPushClient::with_protocol(ClientProtocol::default())
}

fn push_config(protocol: ClientProtocol) -> ClientConfig {
  client_config(protocol, CONNECT_TIMEOUT, READ_TIMEOUT)
}

impl OciPushClient {
  pub fn with_plain_http_for(registry: &str) -> Result<Self, PublishError> {
    Self::with_protocol(ClientProtocol::HttpsExcept(vec![registry.to_string()]))
  }

  fn with_protocol(protocol: ClientProtocol) -> Result<Self, PublishError> {
    Client::try_from(push_config(protocol))
      .map(Self)
      .map_err(|e| PublishError::Network(https::unavailable(&e)))
  }
}

impl PushClient for OciPushClient {
  async fn push(
    &self,
    reference: &Reference,
    auth: &RegistryAuth,
    artifact: &PluginArtifact,
  ) -> Result<PushResponse, PublishError> {
    let sign_in = self.0.auth(reference, auth, RegistryOperation::Push).await.err();
    self
      .0
      .push(
        reference,
        std::slice::from_ref(&artifact.layer),
        artifact.config.clone(),
        auth,
        Some(artifact.manifest.clone()),
      )
      .await
      .map_err(|e| map_push_error(failure_cause(sign_in.as_ref(), &e)))
  }
}

#[must_use]
fn map_push_error(err: &oci_client::errors::OciDistributionError) -> PublishError {
  let msg = registry_error_message(err);
  match error_class(err) {
    ErrorClass::Auth => PublishError::Auth(msg),
    ErrorClass::NotFound | ErrorClass::DigestMismatch | ErrorClass::Network | ErrorClass::Registry => {
      PublishError::Network(msg)
    }
  }
}

pub async fn publish_plugin<C: PushClient>(
  raw_ref: &str,
  wasm: Vec<u8>,
  meta: PluginArtifactMetadata,
  home: &Path,
  client: &C,
) -> Result<PublishOutcome, PublishError> {
  let reference: Reference = raw_ref
    .parse()
    .map_err(|e| PublishError::InvalidReference(format!("'{raw_ref}': {e}")))?;
  let artifact = PluginArtifact::assemble(&wasm, &meta)?;
  let auth = resolve_auth(reference.registry(), home);
  let size = wasm.len() as u64;
  let response = client.push(&reference, &auth, &artifact).await?;
  let digest = digest_from_url(&response.manifest_url).unwrap_or_else(|| "unknown".to_string());
  Ok(PublishOutcome {
    reference: format!("oci://{raw_ref}"),
    digest,
    size,
  })
}

#[must_use]
fn digest_from_url(url: &str) -> Option<String> {
  let idx = url.find("sha256:")?;
  Some(url[idx..].to_string())
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::plugin::artifact::LAYER_MEDIA_TYPE;
  use crate::plugin::artifact::tests::metadata;
  use crate::plugin::resolver::oci::CONFIG_MEDIA_TYPE;
  use crate::plugin::resolver::oci::tests::refuse_login;
  use crate::plugin::resolver::tests::{
    BASIC, SIGNED_IN, basic_challenge, challenge, refused_sign_in, sign_in, store_token, token_exchange, unused_token_server,
  };
  use crate::plugin::world::WorldError;
  use crate::plugin::world::tests::component_importing;
  use wiremock::matchers::{any, header, method, path};
  use wiremock::{Mock, MockServer, ResponseTemplate};

  enum MockOutcome {
    Ok { manifest_url: String },
    Auth,
  }

  struct Seen {
    layer_media: String,
    layer_data: Vec<u8>,
    config_media: String,
    config_json: serde_json::Value,
    artifact_type: Option<String>,
  }

  struct MockPush {
    seen: std::sync::Mutex<Option<Seen>>,
    outcome: MockOutcome,
  }

  impl PushClient for MockPush {
    async fn push(
      &self,
      _reference: &Reference,
      _auth: &RegistryAuth,
      artifact: &PluginArtifact,
    ) -> Result<PushResponse, PublishError> {
      *self.seen.lock().unwrap() = Some(Seen {
        layer_media: artifact.layer.media_type.clone(),
        layer_data: artifact.layer.data.to_vec(),
        config_media: artifact.config.media_type.clone(),
        config_json: serde_json::from_slice(&artifact.config.data).unwrap(),
        artifact_type: artifact.manifest.artifact_type.clone(),
      });
      match &self.outcome {
        MockOutcome::Ok { manifest_url } => Ok(PushResponse {
          config_url: "cfg".into(),
          manifest_url: manifest_url.clone(),
          manifest_digest: "sha256:local".into(),
        }),
        MockOutcome::Auth => Err(PublishError::Auth("401 Unauthorized".into())),
      }
    }
  }

  #[tokio::test]
  async fn publish_pushes_one_artifact_and_returns_digest() {
    let home = tempfile::tempdir().unwrap();
    let client = MockPush {
      seen: std::sync::Mutex::new(None),
      outcome: MockOutcome::Ok {
        manifest_url: "https://reg/v2/w/git/manifests/sha256:abc123".into(),
      },
    };
    let wasm = component_importing(&["0.4.0"]);
    let outcome = publish_plugin("reg.example.com/w/git:2.0.0", wasm.clone(), metadata(), home.path(), &client)
      .await
      .unwrap();

    assert_eq!(outcome.reference, "oci://reg.example.com/w/git:2.0.0");
    assert_eq!(outcome.digest, "sha256:abc123");
    assert_eq!(outcome.size, wasm.len() as u64);

    let seen = client.seen.lock().unwrap().take().unwrap();
    assert_eq!(seen.layer_media, LAYER_MEDIA_TYPE);
    assert_eq!(seen.layer_data, wasm);
    assert_eq!(seen.config_media, CONFIG_MEDIA_TYPE);
    assert_eq!(seen.artifact_type.as_deref(), Some("application/vnd.wasm.component.v1+wasm"));
    assert_eq!(seen.config_json["moonlit"]["world"], "moonlit:plugin@0.4.0");
  }

  #[tokio::test]
  async fn publish_refuses_an_unsupported_contract_before_pushing() {
    let home = tempfile::tempdir().unwrap();
    let client = MockPush {
      seen: std::sync::Mutex::new(None),
      outcome: MockOutcome::Ok {
        manifest_url: "sha256:x".into(),
      },
    };
    let wasm = component_importing(&["0.3.0"]);
    let result = publish_plugin("reg/w/git:1", wasm, metadata(), home.path(), &client).await;
    assert!(
      matches!(result, Err(PublishError::Contract(WorldError::Mismatch(_)))),
      "{result:?}"
    );
    assert!(client.seen.lock().unwrap().is_none());
  }

  #[tokio::test]
  async fn publish_maps_auth_failure() {
    let home = tempfile::tempdir().unwrap();
    let client = MockPush {
      seen: std::sync::Mutex::new(None),
      outcome: MockOutcome::Auth,
    };
    let wasm = component_importing(&["0.4.0"]);
    let result = publish_plugin("reg/w/git:1", wasm, metadata(), home.path(), &client).await;
    assert!(matches!(result, Err(PublishError::Auth(_))), "{result:?}");
  }

  #[tokio::test]
  async fn publish_rejects_invalid_reference() {
    let home = tempfile::tempdir().unwrap();
    let client = MockPush {
      seen: std::sync::Mutex::new(None),
      outcome: MockOutcome::Ok {
        manifest_url: "sha256:x".into(),
      },
    };
    let result = publish_plugin("::not a ref::", b"x".to_vec(), metadata(), home.path(), &client).await;
    assert!(matches!(result, Err(PublishError::InvalidReference(_))), "{result:?}");
  }

  async fn push_registry() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
      .and(path("/v2/"))
      .respond_with(ResponseTemplate::new(200))
      .mount(&server)
      .await;
    server
  }

  const UPLOADS: &str = "/v2/w/git/blobs/uploads/";
  const SESSION: &str = "/v2/w/git/blobs/uploads/session";
  const MANIFEST: &str = "/v2/w/git/manifests/2.0.0";

  async fn mount_uploads(server: &MockServer, authorization: Option<(&str, &str)>) {
    for (verb, route, response) in [
      ("POST", UPLOADS, ResponseTemplate::new(202).insert_header("Location", SESSION)),
      (
        "PATCH",
        SESSION,
        ResponseTemplate::new(202)
          .insert_header("Location", SESSION)
          .insert_header("Range", "0-8"),
      ),
      (
        "PUT",
        SESSION,
        ResponseTemplate::new(201).insert_header("Location", "/v2/w/git/blobs/sha256:blob"),
      ),
      (
        "PUT",
        MANIFEST,
        ResponseTemplate::new(201).insert_header("Location", "/v2/w/git/manifests/sha256:feed"),
      ),
    ] {
      let mut request = Mock::given(method(verb)).and(path(route));
      if let Some((key, value)) = authorization {
        request = request.and(header(key, value));
      }
      request.respond_with(response).mount(server).await;
    }
  }

  async fn push_to(server: &MockServer, home: &Path) -> Result<PublishOutcome, PublishError> {
    let host = server.address().to_string();
    publish_plugin(
      &format!("{host}/w/git:2.0.0"),
      component_importing(&["0.4.0"]),
      metadata(),
      home,
      &OciPushClient::with_plain_http_for(&host).unwrap(),
    )
    .await
  }

  #[tokio::test]
  async fn oci_push_client_uploads_blobs_and_the_manifest() {
    let server = push_registry().await;
    let host = server.address().to_string();
    mount_uploads(&server, None).await;
    let home = tempfile::tempdir().unwrap();

    let wasm = component_importing(&["0.4.0"]);
    let size = wasm.len() as u64;
    let outcome = publish_plugin(
      &format!("{host}/w/git:2.0.0"),
      wasm,
      metadata(),
      home.path(),
      &OciPushClient::with_plain_http_for(&host).unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(outcome.reference, format!("oci://{host}/w/git:2.0.0"));
    assert_eq!(outcome.digest, "sha256:feed");
    assert_eq!(outcome.size, size);
  }

  #[tokio::test]
  async fn oci_push_client_exchanges_a_stored_token_through_the_challenge() {
    let server = push_registry().await;
    let home = tempfile::tempdir().unwrap();
    store_token(&server, home.path());
    token_exchange(any()).mount(&server).await;
    mount_uploads(&server, Some(SIGNED_IN)).await;
    Mock::given(method("POST"))
      .and(path("/v2/w/git/blobs/uploads/"))
      .respond_with(challenge(&server))
      .mount(&server)
      .await;

    let outcome = push_to(&server, home.path()).await.unwrap();
    assert_eq!(outcome.digest, "sha256:feed");
  }

  #[tokio::test]
  async fn a_registry_that_forbids_unsigned_uploads_gets_the_stored_login() {
    let server = MockServer::start().await;
    let home = tempfile::tempdir().unwrap();
    sign_in(&server, home.path()).await;
    mount_uploads(&server, Some(SIGNED_IN)).await;
    Mock::given(method("POST"))
      .and(path("/v2/w/git/blobs/uploads/"))
      .respond_with(ResponseTemplate::new(403))
      .mount(&server)
      .await;

    let outcome = push_to(&server, home.path()).await.unwrap();
    assert_eq!(outcome.digest, "sha256:feed");
  }

  #[tokio::test]
  async fn a_failed_sign_in_service_is_the_cause_of_a_refused_push() {
    for (upload, challenged) in [(401, true), (403, false), (401, false)] {
      let statuses: &[u16] = if challenged { &[429, 503] } else { &[401, 403, 429, 503] };
      for &token in statuses {
        let server = MockServer::start().await;
        let home = tempfile::tempdir().unwrap();
        refuse_login(&server, home.path(), token).await;
        let refusal = if challenged {
          challenge(&server)
        } else {
          ResponseTemplate::new(upload)
        };
        Mock::given(method("POST"))
          .and(path(UPLOADS))
          .respond_with(refusal)
          .expect(1..)
          .mount(&server)
          .await;

        let err = push_to(&server, home.path()).await.unwrap_err();
        if matches!(token, 401 | 403) {
          assert!(
            matches!(&err, PublishError::Auth(message) if message.contains(UPLOADS)),
            "token {token}, upload {upload}: expected the upload refusal, got {err:?}"
          );
        } else {
          let cause = format!("the registry's sign-in service answered with HTTP {token}: ");
          assert!(
            matches!(&err, PublishError::Network(message) if message.starts_with(&cause)),
            "token {token}, upload {upload}, challenged {challenged}: expected Network, got {err:?}"
          );
        }
      }
    }
  }

  #[tokio::test]
  async fn publishing_with_a_basic_challenge_uses_the_stored_token() {
    let server = MockServer::start().await;
    let home = tempfile::tempdir().unwrap();
    store_token(&server, home.path());
    mount_uploads(&server, Some(BASIC)).await;
    Mock::given(any()).respond_with(basic_challenge()).mount(&server).await;

    let outcome = push_to(&server, home.path()).await.unwrap();
    assert_eq!(outcome.digest, "sha256:feed");
  }

  #[tokio::test]
  async fn publishing_with_a_refused_sign_in_address_is_an_auth_error() {
    let token_server = unused_token_server().await;
    let server = MockServer::start().await;
    let home = tempfile::tempdir().unwrap();
    store_token(&server, home.path());
    for (verb, route) in [("GET", "/v2/"), ("POST", "/v2/w/git/blobs/uploads/")] {
      Mock::given(method(verb))
        .and(path(route))
        .respond_with(challenge(&token_server))
        .mount(&server)
        .await;
    }

    let err = push_to(&server, home.path()).await.unwrap_err();
    token_server.verify().await;
    assert!(
      matches!(&err, PublishError::Auth(message) if message == &refused_sign_in(&server)),
      "{err:?}"
    );
  }

  async fn push_failing_with(verb: &str, route: &str, status: u16, body: &str) -> PublishError {
    let server = push_registry().await;
    Mock::given(method(verb))
      .and(path(route))
      .respond_with(ResponseTemplate::new(status).set_body_string(body))
      .expect(1)
      .mount(&server)
      .await;
    mount_uploads(&server, None).await;
    let home = tempfile::tempdir().unwrap();
    let err = push_to(&server, home.path()).await.unwrap_err();
    server.verify().await;
    err
  }

  #[tokio::test]
  async fn a_refused_upload_is_an_auth_error_only_for_a_401_or_403() {
    let denied = r#"{"errors":[{"code":"DENIED","message":"requested access to the resource is denied"}]}"#;
    for (verb, route) in [("POST", UPLOADS), ("PATCH", SESSION), ("PUT", SESSION), ("PUT", MANIFEST)] {
      for (status, body, expected) in [
        (401, "nope", "auth"),
        (403, "nope", "auth"),
        (403, denied, "auth"),
        (400, denied, "network"),
        (404, "nope", "network"),
        (429, "nope", "network"),
        (500, "nope", "network"),
      ] {
        let err = push_failing_with(verb, route, status, body).await;
        assert!(
          matches!(
            (expected, &err),
            ("auth", PublishError::Auth(_)) | ("network", PublishError::Network(_))
          ),
          "{verb} {route}, {status} {body}: expected {expected}, got {err:?}"
        );
      }
    }
  }

  #[test]
  fn digest_is_unknown_when_the_manifest_url_has_none() {
    assert_eq!(digest_from_url("https://reg/v2/w/git/manifests/2.0.0"), None);
  }

  #[test]
  fn the_production_push_client_is_constructible() {
    assert!(new_push_client().is_ok());
  }

  #[test]
  fn push_clients_time_out_like_pulls() {
    let config = push_config(ClientProtocol::default());
    assert_eq!(config.connect_timeout, Some(CONNECT_TIMEOUT));
    assert_eq!(config.read_timeout, Some(READ_TIMEOUT));
  }
}
