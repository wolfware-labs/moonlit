use std::io;
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// How long a plugin computes before it gives its thread back for a moment.
const TICK: Duration = Duration::from_millis(10);

/// Advances the engine's epoch until the engine is gone. It has a thread of its own, because a task would wait for the
/// very threads that plugins hold.
pub(super) fn start(engine: &wasmtime::Engine) -> io::Result<JoinHandle<()>> {
  let engine = engine.weak();
  thread::Builder::new().name("plugin-ticker".to_string()).spawn(move || {
    while let Some(engine) = engine.upgrade() {
      engine.increment_epoch();
      drop(engine);
      thread::sleep(TICK);
    }
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::time::Instant;

  #[test]
  fn the_ticker_ends_with_its_engine() {
    let engine = wasmtime::Engine::default();
    let ticker = start(&engine).unwrap();
    thread::sleep(TICK * 3);
    assert!(!ticker.is_finished());

    drop(engine);

    let deadline = Instant::now() + Duration::from_secs(30);
    while !ticker.is_finished() {
      assert!(Instant::now() < deadline, "the ticker outlives its engine");
      thread::sleep(TICK);
    }
  }
}
