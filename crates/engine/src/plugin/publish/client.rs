use crate::plugin::artifact::{PluginArtifact, PluginArtifactMetadata};
use crate::plugin::publish::error::PublishError;
use crate::plugin::resolver::oci::auth::{is_auth_failure, resolve_auth};
use crate::plugin::resolver::oci::client::client_config;
use crate::plugin::resolver::{CONNECT_TIMEOUT, READ_TIMEOUT};
use oci_client::client::{ClientConfig, ClientProtocol, PushResponse};
use oci_client::secrets::RegistryAuth;
use oci_client::{Client, Reference};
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

#[must_use]
pub fn new_push_client() -> OciPushClient {
  OciPushClient(
    Client::try_from(push_config(ClientProtocol::default()))
      .expect("the OCI client builds with static timeouts and the default TLS backend"),
  )
}

fn push_config(protocol: ClientProtocol) -> ClientConfig {
  client_config(protocol, CONNECT_TIMEOUT, READ_TIMEOUT)
}

#[cfg(test)]
impl OciPushClient {
  #[must_use]
  fn with_plain_http_for(registry: &str) -> Self {
    Self(Client::new(push_config(ClientProtocol::HttpsExcept(vec![
      registry.to_string(),
    ]))))
  }
}

impl PushClient for OciPushClient {
  async fn push(
    &self,
    reference: &Reference,
    auth: &RegistryAuth,
    artifact: &PluginArtifact,
  ) -> Result<PushResponse, PublishError> {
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
      .map_err(|e| map_push_error(&e))
  }
}

#[must_use]
fn map_push_error(err: &oci_client::errors::OciDistributionError) -> PublishError {
  let msg = err.to_string();
  if is_auth_failure(err) {
    PublishError::Auth(msg)
  } else {
    PublishError::Network(msg)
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
  use crate::plugin::world::WorldError;
  use crate::plugin::world::tests::component_importing;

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

  async fn push_registry() -> (wiremock::MockServer, String) {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let server = MockServer::start().await;
    let host = server.address().to_string();
    Mock::given(method("GET"))
      .and(path("/v2/"))
      .respond_with(ResponseTemplate::new(200))
      .mount(&server)
      .await;
    (server, host)
  }

  #[tokio::test]
  async fn oci_push_client_uploads_blobs_and_the_manifest() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (server, host) = push_registry().await;
    let session = "/v2/w/git/blobs/uploads/session";
    Mock::given(method("POST"))
      .and(path("/v2/w/git/blobs/uploads/"))
      .respond_with(ResponseTemplate::new(202).insert_header("Location", session))
      .mount(&server)
      .await;
    Mock::given(method("PATCH"))
      .and(path(session))
      .respond_with(
        ResponseTemplate::new(202)
          .insert_header("Location", session)
          .insert_header("Range", "0-8"),
      )
      .mount(&server)
      .await;
    Mock::given(method("PUT"))
      .and(path(session))
      .respond_with(ResponseTemplate::new(201).insert_header("Location", "/v2/w/git/blobs/sha256:blob"))
      .mount(&server)
      .await;
    Mock::given(method("PUT"))
      .and(path("/v2/w/git/manifests/2.0.0"))
      .respond_with(ResponseTemplate::new(201).insert_header("Location", "/v2/w/git/manifests/sha256:feed"))
      .mount(&server)
      .await;
    let home = tempfile::tempdir().unwrap();

    let wasm = component_importing(&["0.4.0"]);
    let size = wasm.len() as u64;
    let outcome = publish_plugin(
      &format!("{host}/w/git:2.0.0"),
      wasm,
      metadata(),
      home.path(),
      &OciPushClient::with_plain_http_for(&host),
    )
    .await
    .unwrap();

    assert_eq!(outcome.reference, format!("oci://{host}/w/git:2.0.0"));
    assert_eq!(outcome.digest, "sha256:feed");
    assert_eq!(outcome.size, size);
  }

  #[tokio::test]
  async fn oci_push_client_exchanges_a_stored_token_through_the_challenge() {
    use base64::Engine as _;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let server = MockServer::start().await;
    let host = server.address().to_string();
    let basic = format!(
      "Basic {}",
      base64::engine::general_purpose::STANDARD.encode("token:mlp_secret")
    );
    Mock::given(method("GET"))
      .and(path("/v2/"))
      .respond_with(ResponseTemplate::new(401).insert_header(
        "WWW-Authenticate",
        format!("Bearer realm=\"http://{host}/v2/token\",service=\"{host}\"").as_str(),
      ))
      .mount(&server)
      .await;
    Mock::given(method("GET"))
      .and(path("/v2/token"))
      .and(header("Authorization", basic.as_str()))
      .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "token": "registry-jwt" })))
      .mount(&server)
      .await;
    let session = "/v2/w/git/blobs/uploads/session";
    Mock::given(method("POST"))
      .and(path("/v2/w/git/blobs/uploads/"))
      .and(header("Authorization", "Bearer registry-jwt"))
      .respond_with(ResponseTemplate::new(202).insert_header("Location", session))
      .mount(&server)
      .await;
    Mock::given(method("PATCH"))
      .and(path(session))
      .and(header("Authorization", "Bearer registry-jwt"))
      .respond_with(
        ResponseTemplate::new(202)
          .insert_header("Location", session)
          .insert_header("Range", "0-8"),
      )
      .mount(&server)
      .await;
    Mock::given(method("PUT"))
      .and(path(session))
      .and(header("Authorization", "Bearer registry-jwt"))
      .respond_with(ResponseTemplate::new(201).insert_header("Location", "/v2/w/git/blobs/sha256:blob"))
      .mount(&server)
      .await;
    Mock::given(method("PUT"))
      .and(path("/v2/w/git/manifests/2.0.0"))
      .and(header("Authorization", "Bearer registry-jwt"))
      .respond_with(ResponseTemplate::new(201).insert_header("Location", "/v2/w/git/manifests/sha256:feed"))
      .mount(&server)
      .await;
    let home = tempfile::tempdir().unwrap();
    let creds = home.path().join(".config/moonlit/credentials.toml");
    std::fs::create_dir_all(creds.parent().unwrap()).unwrap();
    std::fs::write(&creds, format!("[registries.\"{host}\"]\ntoken = \"mlp_secret\"\n")).unwrap();

    let outcome = publish_plugin(
      &format!("{host}/w/git:2.0.0"),
      component_importing(&["0.4.0"]),
      metadata(),
      home.path(),
      &OciPushClient::with_plain_http_for(&host),
    )
    .await
    .unwrap();

    assert_eq!(outcome.digest, "sha256:feed");
  }

  async fn push_failing_with(status: u16) -> Result<PublishOutcome, PublishError> {
    use wiremock::matchers::method;
    use wiremock::{Mock, ResponseTemplate};
    let (server, host) = push_registry().await;
    Mock::given(method("POST"))
      .respond_with(ResponseTemplate::new(status).set_body_string("nope"))
      .mount(&server)
      .await;
    let home = tempfile::tempdir().unwrap();
    publish_plugin(
      &format!("{host}/w/git:2.0.0"),
      component_importing(&["0.4.0"]),
      metadata(),
      home.path(),
      &OciPushClient::with_plain_http_for(&host),
    )
    .await
  }

  #[tokio::test]
  async fn oci_push_client_maps_a_401_to_an_auth_error() {
    let result = push_failing_with(401).await;
    assert!(matches!(result, Err(PublishError::Auth(_))), "{result:?}");
  }

  #[tokio::test]
  async fn oci_push_client_maps_server_errors_to_network_errors() {
    let result = push_failing_with(500).await;
    assert!(matches!(result, Err(PublishError::Network(_))), "{result:?}");
  }

  #[test]
  fn digest_is_unknown_when_the_manifest_url_has_none() {
    assert_eq!(digest_from_url("https://reg/v2/w/git/manifests/2.0.0"), None);
  }

  #[test]
  fn the_production_push_client_is_constructible() {
    let _client = new_push_client();
  }

  #[test]
  fn push_clients_time_out_like_pulls() {
    let config = push_config(ClientProtocol::default());
    assert_eq!(config.connect_timeout, Some(CONNECT_TIMEOUT));
    assert_eq!(config.read_timeout, Some(READ_TIMEOUT));
  }
}
