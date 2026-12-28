//! Sends a request body: what the host takes before the request goes out, and the rest after it.
//!
//! [`RequestBody`] stands for the host's body, so native tests can run these rules against one that loses what was not
//! flushed. The real one is `HostBody` in `real_host.rs`.

use std::fmt;

/// A request body that is being written. Each method is the WASI call of the same name.
pub trait RequestBody {
  /// How many bytes the next `write` may hold. 0 while the host has no room or a flush is still in progress.
  fn check_write(&self) -> Result<u64, WriteError>;
  fn write(&self, bytes: &[u8]) -> Result<(), WriteError>;
  /// Starts a flush and returns at once. `check_write` tells when it is done.
  fn flush(&self) -> Result<(), WriteError>;
  /// Ends the body. What is not flushed by then may be lost.
  fn finish(self) -> Result<(), String>;
}

#[derive(Debug)]
pub enum WriteError {
  Closed,
  Failed(String),
}

impl fmt::Display for WriteError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Closed => f.write_str("the stream is closed"),
      Self::Failed(reason) => f.write_str(reason),
    }
  }
}

/// A body the host had not fully taken before the request was sent.
pub struct Unsent<'a, B> {
  body: B,
  bytes: &'a [u8],
}

/// Gives the host as much of the body as it takes before the request is sent, and ends the body when that is all of it.
pub fn buffer_body<B: RequestBody>(body: B, bytes: &[u8]) -> Result<Option<Unsent<'_, B>>, String> {
  let bytes = write_ready(&body, bytes).map_err(|e| format!("write: {e}"))?;
  if !bytes.is_empty() {
    return Ok(Some(Unsent { body, bytes }));
  }
  body.finish()?;
  Ok(None)
}

/// Sends the rest of the body of a request that is on its way. `wait_for_room` returns false once the server has answered.
/// Returns the body when the server answered before taking all of it: dropping it closes the connection, so the caller
/// keeps it until it has read the answer.
pub fn send_rest<B: RequestBody>(unsent: Unsent<'_, B>, wait_for_room: impl Fn(&B) -> bool) -> Result<Option<B>, String> {
  let Unsent { body, bytes } = unsent;
  let complete = match write_until_answered(&body, bytes, wait_for_room) {
    Ok(complete) => complete,
    // The request failed, and its response holds the reason.
    Err(WriteError::Closed) => false,
    Err(e) => return Err(format!("write: {e}")),
  };
  if !complete {
    return Ok(Some(body));
  }
  body.finish()?;
  Ok(None)
}

/// Whether the host took every byte before the server answered.
fn write_until_answered<B: RequestBody>(
  body: &B,
  mut bytes: &[u8],
  wait_for_room: impl Fn(&B) -> bool,
) -> Result<bool, WriteError> {
  while !bytes.is_empty() {
    if !wait_for_room(body) {
      return Ok(false);
    }
    bytes = write_ready(body, bytes)?;
  }
  Ok(true)
}

/// Writes until the host has no room. Returns what is left.
fn write_ready<'a>(body: &impl RequestBody, mut bytes: &'a [u8]) -> Result<&'a [u8], WriteError> {
  while !bytes.is_empty() {
    let room = usize::try_from(body.check_write()?).unwrap_or(usize::MAX);
    if room == 0 {
      break;
    }
    let (chunk, rest) = bytes.split_at(room.min(bytes.len()));
    body.write(chunk)?;
    body.flush()?;
    bytes = rest;
  }
  Ok(bytes)
}

#[cfg(test)]
mod tests {
  use std::cell::{Cell, RefCell};
  use std::collections::VecDeque;

  use super::*;

  const CHUNK: usize = 4;

  /// A host that takes `slots` writes of `CHUNK` bytes at a time. A flush is done once a slot is free, so `slots: 1` is the
  /// strictest host the contract allows and `slots: 2` is the one the CLI runs.
  #[derive(Default)]
  struct FakeHost {
    slots: usize,
    unflushed: RefCell<Vec<u8>>,
    in_flight: RefCell<VecDeque<Vec<u8>>>,
    received: RefCell<Vec<u8>>,
    finished: Cell<bool>,
    check_fails: RefCell<Option<WriteError>>,
    flush_fails: RefCell<Option<WriteError>>,
  }

  impl FakeHost {
    fn new(slots: usize) -> Self {
      Self {
        slots,
        ..Self::default()
      }
    }

    fn has_room(&self) -> bool {
      self.in_flight.borrow().len() < self.slots
    }
  }

  struct FakeBody<'a>(&'a FakeHost);

  impl RequestBody for FakeBody<'_> {
    fn check_write(&self) -> Result<u64, WriteError> {
      match self.0.check_fails.take() {
        Some(error) => Err(error),
        None if self.0.has_room() => Ok(CHUNK as u64),
        None => Ok(0),
      }
    }
    fn write(&self, bytes: &[u8]) -> Result<(), WriteError> {
      assert!(self.0.has_room() && bytes.len() <= CHUNK, "write without a permit");
      self.0.unflushed.borrow_mut().extend(bytes);
      Ok(())
    }
    fn flush(&self) -> Result<(), WriteError> {
      self.0.in_flight.borrow_mut().push_back(self.0.unflushed.take());
      self.0.flush_fails.take().map_or(Ok(()), Err)
    }
    /// Loses what is not flushed.
    fn finish(self) -> Result<(), String> {
      if self.0.has_room() {
        self
          .0
          .received
          .borrow_mut()
          .extend(self.0.in_flight.take().into_iter().flatten());
      }
      self.0.finished.set(true);
      Ok(())
    }
  }

  fn pattern(size: usize) -> Vec<u8> {
    (0..=250).cycle().take(size).collect()
  }

  #[test]
  fn a_body_the_host_has_flushed_ends_before_the_request() {
    let host = FakeHost::new(2);
    assert!(buffer_body(FakeBody(&host), &pattern(CHUNK)).unwrap().is_none());
    assert!(host.finished.get());
  }

  #[test]
  fn an_answer_leaves_the_body_unfinished() {
    let size = 3 * CHUNK;
    let host = FakeHost::new(2);
    let bytes = pattern(size);
    let unsent = buffer_body(FakeBody(&host), &bytes).unwrap().expect("the host is full");
    assert!(send_rest(unsent, |_| false).unwrap().is_some(), "{size} bytes");
    assert!(!host.finished.get(), "{size} bytes");
  }

  #[test]
  fn a_body_closed_after_the_request_is_left_to_the_response() {
    let host = FakeHost::new(2);
    let bytes = pattern(3 * CHUNK);
    let unsent = buffer_body(FakeBody(&host), &bytes).unwrap().expect("the host is full");
    let unfinished = send_rest(unsent, |body| {
      body.0.check_fails.replace(Some(WriteError::Closed));
      true
    });
    assert!(unfinished.unwrap().is_some());
    assert!(!host.finished.get());
  }

  #[test]
  fn a_failed_write_is_named() {
    for (error, message) in [
      (WriteError::Closed, "write: the stream is closed"),
      (WriteError::Failed("boom".to_string()), "write: boom"),
    ] {
      let host = FakeHost::new(2);
      host.check_fails.replace(Some(error));
      assert_eq!(buffer_body(FakeBody(&host), b"abc").err().as_deref(), Some(message));
    }
    let host = FakeHost::new(2);
    let bytes = pattern(3 * CHUNK);
    let unsent = buffer_body(FakeBody(&host), &bytes).unwrap().expect("the host is full");
    let result = send_rest(unsent, |body| {
      body.0.check_fails.replace(Some(WriteError::Failed("boom".to_string())));
      true
    });
    assert_eq!(result.err().as_deref(), Some("write: boom"));
  }
}
