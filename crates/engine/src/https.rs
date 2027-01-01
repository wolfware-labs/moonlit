//! The message for a machine that cannot verify HTTPS servers.

/// Says why no HTTPS client could be built and what to do about it. `error` is the build error: its own text can be as
/// little as "builder error", so the message names the last cause behind it.
#[must_use]
pub fn unavailable(error: &(dyn std::error::Error + 'static)) -> String {
  let mut cause = error;
  while let Some(source) = cause.source() {
    cause = source;
  }
  format!(
    "cannot verify HTTPS servers on this machine: {cause}. Install the system's certificate authorities (the \
     ca-certificates package on most Linux distributions), or set SSL_CERT_FILE to a PEM file that holds them"
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  #[derive(Debug, thiserror::Error)]
  #[error("builder error")]
  struct Outer(#[source] Middle);

  #[derive(Debug, thiserror::Error)]
  #[error("bad TLS setup")]
  struct Middle(#[source] std::io::Error);

  #[test]
  fn unavailable_names_the_last_cause_and_the_fix() {
    let error = Outer(Middle(std::io::Error::other("no authorities")));
    let message = unavailable(&error);
    assert!(
      message.starts_with("cannot verify HTTPS servers on this machine: no authorities. "),
      "{message}"
    );
    assert!(
      message.contains("ca-certificates") && message.contains("SSL_CERT_FILE"),
      "{message}"
    );
  }

  #[test]
  fn unavailable_names_an_error_that_has_no_cause() {
    let message = unavailable(&std::io::Error::other("no authorities"));
    assert!(message.contains(": no authorities. "), "{message}");
  }
}
