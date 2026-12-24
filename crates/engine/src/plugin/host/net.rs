use crate::pipeline::config::Permissions;
use crate::plugin::host::HostEventSink;
use crate::plugin::host::auth::build_globset;
use crate::plugin::host::state::{Denial, DenialLog};
use crate::plugin::permissions::PermissionKind;
use globset::GlobSet;
use http_body_util::BodyExt;
use hyper::http;
use hyper::http::uri::Scheme;
use rustls::crypto::aws_lc_rs;
use rustls::{ClientConfig, ConfigBuilder, RootCertStore, WantsVerifier};
use rustls_platform_verifier::BuilderVerifierExt;
use std::future::Future;
use std::sync::{Arc, LazyLock};
use wasmtime_wasi_http::{Error, RequestOptions, WasiBody, WasiHttpHooks, default_send_request_with_tls_config};

/// Trusts the machine's certificate authorities, as the engine's own downloads do. Loaded once, at the first request
/// that needs them.
static MACHINE_TRUST: LazyLock<Result<Arc<ClientConfig>, rustls::Error>> = LazyLock::new(load_machine_trust);

/// Trusts no server. A plain HTTP request also has to pass a TLS configuration, and must work on a machine without
/// certificate authorities.
static NO_TRUST: LazyLock<Arc<ClientConfig>> = LazyLock::new(|| {
  let config = tls_client()
    .with_root_certificates(RootCertStore::empty())
    .with_no_client_auth();
  Arc::new(config)
});

/// Names the crypto provider, because the build links two and rustls does not choose between them.
fn tls_client() -> ConfigBuilder<ClientConfig, WantsVerifier> {
  ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
    .with_safe_default_protocol_versions()
    .expect("the provider supports rustls's default TLS versions")
}

/// Loads the machine's certificate authorities, which on Linux reads them from disk. Fails on a machine that has none.
/// Public for the benchmark; requests share the copy in `MACHINE_TRUST`.
pub fn load_machine_trust() -> Result<Arc<ClientConfig>, rustls::Error> {
  let config = tls_client().with_platform_verifier()?.with_no_client_auth();
  Ok(Arc::new(config))
}

fn tls_config(scheme: Option<&Scheme>) -> Result<Arc<ClientConfig>, Error> {
  if scheme != Some(&Scheme::HTTPS) {
    return Ok(NO_TRUST.clone());
  }
  MACHINE_TRUST
    .clone()
    .map_err(|e| Error::InternalError(Some(format!("cannot verify HTTPS servers on this machine: {e}"))))
}

pub struct AllowlistHooks {
  allowed: GlobSet,
  events: Arc<dyn HostEventSink>,
  denials: DenialLog,
  step: String,
}

impl AllowlistHooks {
  #[must_use]
  pub fn new(p: &Permissions, events: Arc<dyn HostEventSink>, denials: DenialLog) -> Self {
    Self {
      allowed: build_globset(&p.network),
      events,
      denials,
      step: String::new(),
    }
  }

  pub fn set_step(&mut self, step: &str) {
    step.clone_into(&mut self.step);
  }
}

type SendResult = Box<
  dyn Future<Output = Result<(http::Response<WasiBody>, Box<dyn Future<Output = Result<(), Error>> + Send>), Error>> + Send,
>;

impl WasiHttpHooks for AllowlistHooks {
  fn send_request(
    &mut self,
    request: http::Request<WasiBody>,
    options: Option<RequestOptions>,
    fut: Box<dyn Future<Output = Result<(), Error>> + Send>,
  ) -> SendResult {
    let host = request.uri().host().unwrap_or_default().to_string();

    if !self.allowed.is_match(&host) {
      self.denials.record(
        self.events.as_ref(),
        &self.step,
        Denial::ungranted(PermissionKind::Network, &host),
      );
      return Box::new(async move { Err(Error::HttpRequestDenied) });
    }

    _ = fut;
    Box::new(async move {
      let tls = tls_config(request.uri().scheme())?;
      let (res, io) = default_send_request_with_tls_config(request, options, tls).await?;
      Ok((
        res.map(BodyExt::boxed_unsync),
        Box::new(io) as Box<dyn Future<Output = _> + Send>,
      ))
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn only_https_uses_machine_trust() {
    for scheme in [Some(&Scheme::HTTP), None] {
      let config = tls_config(scheme).unwrap();
      assert!(Arc::ptr_eq(&config, &NO_TRUST), "expected NO_TRUST for {scheme:?}");
    }

    let https = tls_config(Some(&Scheme::HTTPS));
    assert_eq!(
      https.as_ref().ok().map(Arc::as_ptr),
      MACHINE_TRUST.as_ref().ok().map(Arc::as_ptr),
      "HTTPS must use MACHINE_TRUST or fail if it could not be loaded"
    );
  }
}
