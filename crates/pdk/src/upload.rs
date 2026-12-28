//! Sends a request body: what the host takes before the request goes out, and the rest after it.
//!
//! [`RequestBody`] stands for the host's body, so native tests can run these rules against one that loses what was not
//! flushed. The real one is `HostBody` in `real_host.rs`.
//!
//! Once the request is on its way:
//!
//! | Bytes left | The host | The kit |
//! |---|---|---|
//! | yes | has room, whether or not the server has answered | writes |
//! | yes | has no room, and the server has answered | keeps the body until the answer is read |
//! | yes | closed the stream | keeps the body; the response says why |
//! | no | has done the last flush | ends the body |
//! | no | has not done the last flush, and the server has answered | keeps the body until the answer is read |
//! | no | closed the stream | ends the body; the response says how the request went |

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
pub fn buffer_body<B: RequestBody>(body: B, mut bytes: &[u8]) -> Result<Option<Unsent<'_, B>>, String> {
  if !write_ready(&body, &mut bytes).map_err(|e| format!("write: {e}"))? {
    return Ok(Some(Unsent { body, bytes }));
  }
  body.finish()?;
  Ok(None)
}

/// Sends the rest of the body of a request that is on its way. `wait_for_room` returns false when the server has answered
/// and the host has no room. Returns the body when it is not ended: dropping it closes the connection, so the caller keeps
/// it until it has read the answer.
pub fn send_rest<B: RequestBody>(unsent: Unsent<'_, B>, wait_for_room: impl Fn(&B) -> bool) -> Result<Option<B>, String> {
  let Unsent { body, mut bytes } = unsent;
  match write_until_answered(&body, &mut bytes, wait_for_room) {
    Ok(true) => body.finish().map(|()| None),
    // Closed with nothing left to write: the last flush can no longer end, and only the response knows how it went.
    Err(WriteError::Closed) if bytes.is_empty() => body.finish().map(|()| None),
    // Closed with bytes left: the request failed, and its response holds the reason.
    Ok(false) | Err(WriteError::Closed) => Ok(Some(body)),
    Err(e) => Err(format!("write: {e}")),
  }
}

/// Whether the host took every byte and completed the last flush.
fn write_until_answered<B: RequestBody>(
  body: &B,
  bytes: &mut &[u8],
  wait_for_room: impl Fn(&B) -> bool,
) -> Result<bool, WriteError> {
  while wait_for_room(body) {
    if write_ready(body, bytes)? {
      return Ok(true);
    }
  }
  Ok(false)
}

/// Writes until the host has no room, and takes what it wrote off `bytes`. True once every byte is written and flushed.
fn write_ready(body: &impl RequestBody, bytes: &mut &[u8]) -> Result<bool, WriteError> {
  loop {
    let room = usize::try_from(body.check_write()?).unwrap_or(usize::MAX);
    if room == 0 {
      return Ok(false);
    }
    if bytes.is_empty() {
      return Ok(true);
    }
    let (chunk, rest) = bytes.split_at(room.min(bytes.len()));
    body.write(chunk)?;
    // Before the flush, which can already report `Closed`.
    *bytes = rest;
    body.flush()?;
  }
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

    fn take_all(&self) {
      self.received.borrow_mut().extend(self.in_flight.take().into_iter().flatten());
    }

    /// What the running request does while the kit waits.
    fn take_one(&self) -> bool {
      let chunk = self
        .in_flight
        .borrow_mut()
        .pop_front()
        .expect("a wait only when the host is full");
      self.received.borrow_mut().extend(chunk);
      true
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
      let closed = self.0.flush_fails.take();
      if closed.is_some() {
        self.0.take_all();
      }
      closed.map_or(Ok(()), Err)
    }
    /// Loses what is not flushed.
    fn finish(self) -> Result<(), String> {
      if self.0.has_room() {
        self.0.take_all();
      }
      self.0.finished.set(true);
      Ok(())
    }
  }

  fn pattern(size: usize) -> Vec<u8> {
    (0..=250).cycle().take(size).collect()
  }

  #[test]
  fn every_byte_is_flushed_before_the_body_ends() {
    for slots in [1, 2] {
      for size in [0, 1, CHUNK, CHUNK + 1, 2 * CHUNK, 2 * CHUNK + 1, 8 * CHUNK] {
        let host = FakeHost::new(slots);
        let bytes = pattern(size);
        if let Some(unsent) = buffer_body(FakeBody(&host), &bytes).unwrap() {
          let unfinished = send_rest(unsent, |body| body.0.take_one()).unwrap();
          assert!(unfinished.is_none(), "{size} bytes, {slots} slots");
        }
        assert!(host.finished.get(), "{size} bytes, {slots} slots");
        assert_eq!(*host.received.borrow(), bytes, "{size} bytes, {slots} slots");
      }
    }
  }

  #[test]
  fn a_body_the_host_has_flushed_ends_before_the_request() {
    let host = FakeHost::new(2);
    let bytes = pattern(CHUNK);
    assert!(buffer_body(FakeBody(&host), &bytes).unwrap().is_none());
    assert!(host.finished.get());
    assert_eq!(*host.received.borrow(), bytes);
  }

  #[test]
  fn an_answer_leaves_the_body_unfinished() {
    for size in [3 * CHUNK, 2 * CHUNK] {
      let host = FakeHost::new(2);
      let bytes = pattern(size);
      let unsent = buffer_body(FakeBody(&host), &bytes).unwrap().expect("the host is full");
      assert!(send_rest(unsent, |_| false).unwrap().is_some(), "{size} bytes");
      assert!(!host.finished.get(), "{size} bytes");
    }
  }

  #[test]
  fn a_body_closed_after_the_request_is_left_to_the_response() {
    let host = FakeHost::new(2);
    let bytes = pattern(3 * CHUNK);
    let unsent = buffer_body(FakeBody(&host), &bytes).unwrap().expect("the host is full");
    let unfinished = send_rest(unsent, |body| {
      assert!(body.0.check_fails.replace(Some(WriteError::Closed)).is_none());
      true
    });
    assert!(unfinished.unwrap().is_some());
    assert!(!host.finished.get());
  }

  #[test]
  fn a_body_closed_after_its_last_byte_is_ended() {
    for (size, closed_by_flush) in [(3 * CHUNK, true), (2 * CHUNK, false)] {
      let host = FakeHost::new(2);
      let bytes = pattern(size);
      let unsent = buffer_body(FakeBody(&host), &bytes).unwrap().expect("the host is full");
      let unfinished = send_rest(unsent, |body| {
        let closes = if closed_by_flush {
          &body.0.flush_fails
        } else {
          &body.0.check_fails
        };
        closes.replace(Some(WriteError::Closed));
        body.0.take_one()
      });
      assert!(unfinished.unwrap().is_none(), "{size} bytes");
      assert!(host.finished.get(), "{size} bytes");
      assert_eq!(*host.received.borrow(), bytes, "{size} bytes");
    }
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
