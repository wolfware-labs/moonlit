use oci_client::errors::{OciDistributionError, OciError, OciErrorCode};

/// What a failed request to an OCI registry means to Moonlit, for pulls and publishing alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorClass {
  Auth,
  NotFound,
  DigestMismatch,
  Network,
  Registry,
}

/// The one place that reads an OCI error. It has no catch-all arm, so a variant added by the library does not compile
/// until it gets a class.
#[must_use]
pub(crate) fn error_class(err: &OciDistributionError) -> ErrorClass {
  match err {
    OciDistributionError::UnauthorizedError { .. } | OciDistributionError::UntrustedTokenRealm { .. } => ErrorClass::Auth,
    OciDistributionError::AuthenticationFailure { status, .. } => {
      if matches!(status, 429 | 500..=599) {
        ErrorClass::Registry
      } else {
        ErrorClass::Auth
      }
    }
    OciDistributionError::ServerError { code, .. } => refusal_class(*code, &[]),
    OciDistributionError::RegistryError { code, envelope, .. } => refusal_class(*code, &envelope.errors),
    OciDistributionError::ImageManifestNotFoundError(_) => ErrorClass::NotFound,
    OciDistributionError::DigestError(_) => ErrorClass::DigestMismatch,
    // Any other reqwest error means that the exchange with the server broke off.
    OciDistributionError::RequestError(e) if e.is_builder() || e.is_redirect() => ErrorClass::Registry,
    OciDistributionError::RequestError(_) => ErrorClass::Network,
    OciDistributionError::TransportError(_)
    | OciDistributionError::ConfigConversionError(_)
    | OciDistributionError::DigestRequired(_)
    | OciDistributionError::GenericError(_)
    | OciDistributionError::HeaderValueError(_)
    | OciDistributionError::ImageIndexParsingNoPlatformResolverError
    | OciDistributionError::IncompatibleLayerMediaTypeError(_)
    | OciDistributionError::IoError(_)
    | OciDistributionError::JsonError(_)
    | OciDistributionError::ManifestEncodingError(_)
    | OciDistributionError::ManifestParsingError(_)
    | OciDistributionError::PushNoDataError
    | OciDistributionError::PushLayerNoDataError
    | OciDistributionError::PullNoLayersError
    | OciDistributionError::RegistryNoDigestError
    | OciDistributionError::RegistryNoLocationError
    | OciDistributionError::RegistryTokenDecodeError(_)
    | OciDistributionError::SpecViolationError(_)
    | OciDistributionError::TooManyListingPages { .. }
    | OciDistributionError::UrlParseError(_)
    | OciDistributionError::UnsupportedMediaTypeError(_)
    | OciDistributionError::UnsupportedSchemaVersionError(_)
    | OciDistributionError::VersionedParsingError(_) => ErrorClass::Registry,
  }
}

/// If the sign-in service failed, a registry that then refuses the unsigned request says nothing about the login.
/// Report the sign-in error in that case.
#[must_use]
pub(crate) fn failure_cause<'a>(
  sign_in: Option<&'a OciDistributionError>,
  request: &'a OciDistributionError,
) -> &'a OciDistributionError {
  match sign_in {
    Some(cause) if error_class(request) == ErrorClass::Auth && error_class(cause) != ErrorClass::Auth => cause,
    _ => request,
  }
}

/// The HTTP status with which a token service refused the login it was sent. A rate limit, a failed service and a sign-in
/// address that Moonlit does not trust say nothing about the login, so they give `None`.
#[must_use]
pub(crate) fn refused_login_status(sign_in: &OciDistributionError) -> Option<u16> {
  match sign_in {
    OciDistributionError::AuthenticationFailure { status, .. } if error_class(sign_in) == ErrorClass::Auth => Some(*status),
    _ => None,
  }
}

/// The status decides. The codes only add a sign-in problem to a 404, and decide for the statuses that say nothing.
#[must_use]
fn refusal_class(status: u16, errors: &[OciError]) -> ErrorClass {
  let names = |class| errors.iter().any(|e| code_class(&e.code) == class);
  if matches!(status, 401 | 403) || names(ErrorClass::Auth) {
    ErrorClass::Auth
  } else if status == 404 || names(ErrorClass::NotFound) {
    ErrorClass::NotFound
  } else {
    ErrorClass::Registry
  }
}

#[must_use]
fn code_class(code: &OciErrorCode) -> ErrorClass {
  match code {
    OciErrorCode::Unauthorized | OciErrorCode::Denied => ErrorClass::Auth,
    OciErrorCode::ManifestUnknown | OciErrorCode::BlobUnknown | OciErrorCode::NameUnknown | OciErrorCode::NotFound => {
      ErrorClass::NotFound
    }
    OciErrorCode::BlobUploadInvalid
    | OciErrorCode::BlobUploadUnknown
    | OciErrorCode::DigestInvalid
    | OciErrorCode::ManifestBlobUnknown
    | OciErrorCode::ManifestInvalid
    | OciErrorCode::ManifestUnverified
    | OciErrorCode::NameInvalid
    | OciErrorCode::SizeInvalid
    | OciErrorCode::TagInvalid
    | OciErrorCode::Unsupported
    | OciErrorCode::Toomanyrequests
    | OciErrorCode::Other(_) => ErrorClass::Registry,
  }
}

#[must_use]
pub(crate) fn registry_error_message(err: &OciDistributionError) -> String {
  match err {
    OciDistributionError::UntrustedTokenRealm { registry } => {
      format!("{registry} asks to sign in at an address Moonlit does not trust, so no credentials were sent there")
    }
    OciDistributionError::AuthenticationFailure { status, reason } if error_class(err) == ErrorClass::Registry => {
      format!("the registry's sign-in service answered with HTTP {status}: {reason}")
    }
    _ => err.to_string(),
  }
}

#[cfg(test)]
mod tests {
  use super::ErrorClass::{Auth, DigestMismatch, Network, NotFound, Registry};
  use super::{error_class, refused_login_status, registry_error_message};
  use crate::plugin::resolver::tests::stalling_server;
  use oci_client::errors::{DigestError, OciDistributionError as Error, OciEnvelope, OciError, OciErrorCode as Code};
  use reqwest::header::HeaderValue;
  use std::time::Duration;

  #[test]
  fn a_refusal_is_classed_by_its_status_then_its_error_codes() {
    for code in 100..=599 {
      for (codes, on_404, otherwise) in [
        (vec![], NotFound, Registry),
        (vec![Code::Unauthorized], Auth, Auth),
        (vec![Code::Denied], Auth, Auth),
        (vec![Code::ManifestUnknown], NotFound, NotFound),
        (vec![Code::BlobUnknown], NotFound, NotFound),
        (vec![Code::NameUnknown], NotFound, NotFound),
        (vec![Code::NotFound], NotFound, NotFound),
        (vec![Code::BlobUploadInvalid], NotFound, Registry),
        (vec![Code::BlobUploadUnknown], NotFound, Registry),
        (vec![Code::DigestInvalid], NotFound, Registry),
        (vec![Code::ManifestBlobUnknown], NotFound, Registry),
        (vec![Code::ManifestInvalid], NotFound, Registry),
        (vec![Code::ManifestUnverified], NotFound, Registry),
        (vec![Code::NameInvalid], NotFound, Registry),
        (vec![Code::SizeInvalid], NotFound, Registry),
        (vec![Code::TagInvalid], NotFound, Registry),
        (vec![Code::Unsupported], NotFound, Registry),
        (vec![Code::Toomanyrequests], NotFound, Registry),
        (vec![Code::Other("LOCKED".into())], NotFound, Registry),
        (vec![Code::ManifestUnknown, Code::Denied], Auth, Auth),
        (vec![Code::Denied, Code::ManifestUnknown], Auth, Auth),
        (vec![Code::Unsupported, Code::BlobUnknown], NotFound, NotFound),
      ] {
        let expected = match code {
          401 | 403 => Auth,
          404 => on_404,
          _ => otherwise,
        };
        let errors = codes
          .into_iter()
          .map(|code| OciError {
            code,
            message: String::new(),
            detail: serde_json::Value::Null,
          })
          .collect();
        let err = Error::RegistryError {
          code,
          envelope: OciEnvelope { errors },
          url: String::new(),
        };
        assert_eq!(error_class(&err), expected, "{err:?}");
      }
    }
  }

  #[test]
  fn a_refusal_without_an_error_list_is_classed_by_its_status() {
    for code in 100..=599 {
      let expected = match code {
        401 | 403 => Auth,
        404 => NotFound,
        _ => Registry,
      };
      let err = Error::ServerError {
        code,
        url: String::new(),
        message: String::new(),
      };
      assert_eq!(error_class(&err), expected, "{err:?}");
    }
  }

  #[test]
  fn a_token_service_rate_limit_or_server_error_is_a_registry_error() {
    for (statuses, expected) in [
      (100..=428, Auth),
      (429..=429, Registry),
      (430..=499, Auth),
      (500..=599, Registry),
    ] {
      for status in statuses {
        let err = Error::AuthenticationFailure {
          status,
          reason: String::new(),
        };
        assert_eq!(error_class(&err), expected, "{err:?}");
      }
    }
  }

  #[test]
  fn only_a_token_service_that_turns_the_login_down_refuses_it() {
    for (status, expected) in [(400, Some(400)), (401, Some(401)), (403, Some(403)), (429, None), (503, None)] {
      let err = Error::AuthenticationFailure {
        status,
        reason: String::new(),
      };
      assert_eq!(refused_login_status(&err), expected, "{err:?}");
    }
    for err in [
      Error::UntrustedTokenRealm {
        registry: "registry.example".into(),
      },
      Error::UnauthorizedError { url: String::new() },
    ] {
      assert_eq!(refused_login_status(&err), None, "{err:?}");
    }
  }

  #[test]
  fn errors_without_a_status_have_a_class_of_their_own() {
    let header = HeaderValue::from_bytes(&[0xff]).unwrap().to_str().unwrap_err();
    let encoding = String::from_utf8(vec![0xff]).unwrap_err().utf8_error();
    let json = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
    for (err, expected) in [
      (Error::UnauthorizedError { url: String::new() }, Auth),
      (
        Error::UntrustedTokenRealm {
          registry: "registry.example".into(),
        },
        Auth,
      ),
      (Error::ImageManifestNotFoundError("missing".into()), NotFound),
      (Error::DigestError(DigestError::MissingAlgorithm), DigestMismatch),
      (Error::ConfigConversionError("invalid".into()), Registry),
      (Error::DigestRequired("plugin".into()), Registry),
      (Error::GenericError(None), Registry),
      (Error::HeaderValueError(header), Registry),
      (Error::ImageIndexParsingNoPlatformResolverError, Registry),
      (Error::IncompatibleLayerMediaTypeError("text/plain".into()), Registry),
      (Error::IoError(std::io::Error::other("closed")), Registry),
      (Error::JsonError(json), Registry),
      (Error::ManifestEncodingError(encoding), Registry),
      (Error::ManifestParsingError("invalid".into()), Registry),
      (Error::PushNoDataError, Registry),
      (Error::PushLayerNoDataError, Registry),
      (Error::PullNoLayersError, Registry),
      (Error::RegistryNoDigestError, Registry),
      (Error::RegistryNoLocationError, Registry),
      (Error::RegistryTokenDecodeError("invalid".into()), Registry),
      (Error::SpecViolationError("invalid".into()), Registry),
      (Error::TooManyListingPages { limit: 10 }, Registry),
      (Error::TransportError("closed".into()), Registry),
      (Error::UrlParseError("invalid".into()), Registry),
      (Error::UnsupportedMediaTypeError("text/plain".into()), Registry),
      (Error::UnsupportedSchemaVersionError(3), Registry),
      (Error::VersionedParsingError("invalid".into()), Registry),
    ] {
      assert_eq!(error_class(&err), expected, "{err:?}");
    }
  }

  #[test]
  fn only_a_failing_token_service_is_named_in_its_error() {
    for (status, expected) in [
      (429, "the registry's sign-in service answered with HTTP 429: slow down"),
      (503, "the registry's sign-in service answered with HTTP 503: slow down"),
      (401, "Authentication failure (HTTP 401): slow down"),
    ] {
      let err = Error::AuthenticationFailure {
        status,
        reason: "slow down".into(),
      };
      assert_eq!(registry_error_message(&err), expected, "HTTP {status}");
    }
  }

  #[tokio::test]
  async fn a_request_that_cannot_be_built_is_a_registry_error() {
    let err = reqwest::Client::new().get("not a url").send().await.unwrap_err();
    assert!(!err.is_connect() && !err.is_timeout() && !err.is_request());
    assert_eq!(error_class(&err.into()), Registry);
  }

  #[tokio::test]
  async fn a_redirect_that_never_ends_is_a_registry_error() {
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let server = MockServer::start().await;
    Mock::given(any())
      .respond_with(ResponseTemplate::new(302).insert_header("Location", "/"))
      .mount(&server)
      .await;
    let err = reqwest::Client::new().get(server.uri()).send().await.unwrap_err();
    assert!(err.is_redirect(), "{err:?}");
    assert_eq!(error_class(&err.into()), Registry);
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
    assert_eq!(error_class(&err.into()), Network);
  }
}
