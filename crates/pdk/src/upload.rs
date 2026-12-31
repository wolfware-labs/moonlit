//! Decides each step of sending a request body. The loop that makes the host calls is `Upload` in `real_host.rs`.

/// What the host says about the body's stream.
#[derive(Clone, Copy, Debug)]
pub enum Stream {
  /// Takes this many bytes now. 0 while it is full or a flush is not done.
  Room(usize),
  Closed,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
  Write(usize),
  /// Wait for room or for the server's answer.
  Wait,
  /// Every byte was written. End the body.
  Finish,
  /// Keep the body as it is until the response is read, which says how the request went.
  Leave,
}

/// Room wins over an answer: a server may answer first and still read the body.
pub fn next(left: usize, stream: Stream, answered: bool) -> Step {
  match (left, stream) {
    (0, Stream::Room(1..) | Stream::Closed) => Step::Finish,
    (_, Stream::Closed) => Step::Leave,
    (_, Stream::Room(0)) if answered => Step::Leave,
    (_, Stream::Room(0)) => Step::Wait,
    (_, Stream::Room(room)) => Step::Write(room.min(left)),
  }
}

#[cfg(test)]
mod tests {
  use super::Step::{Finish, Leave, Wait, Write};
  use super::Stream::{Closed, Room};
  use super::*;

  #[test]
  fn each_state_has_one_step() {
    for (left, stream, answered, step) in [
      (9, Room(4), false, Write(4)),
      (9, Room(4), true, Write(4)),
      (3, Room(4), false, Write(3)),
      (9, Room(0), false, Wait),
      (9, Room(0), true, Leave),
      (9, Closed, false, Leave),
      (9, Closed, true, Leave),
      (0, Room(4), false, Finish),
      (0, Room(4), true, Finish),
      (0, Room(0), false, Wait),
      (0, Room(0), true, Leave),
      (0, Closed, false, Finish),
      (0, Closed, true, Finish),
    ] {
      let state = format!("{left} bytes left, {stream:?}, answered: {answered}");
      assert_eq!(next(left, stream, answered), step, "{state}");
    }
  }
}
