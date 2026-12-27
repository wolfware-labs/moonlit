use std::future::poll_fn;
use std::pin::pin;
use std::task::Poll;
use std::time::{Duration, Instant};

/// How long one call into a plugin may take. A call that reaches a limit fails, and its plugin cannot be used again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallLimits {
  /// The time the plugin may compute. Waiting for a program, the network or a timer does not count.
  pub cpu: Duration,
  /// The time from start to end, waiting included.
  pub elapsed: Option<Duration>,
}

impl Default for CallLimits {
  fn default() -> Self {
    Self {
      cpu: Duration::from_mins(15),
      elapsed: None,
    }
  }
}

impl CallLimits {
  /// Runs `call` until it ends or reaches a limit. A plugin yields at every tick of the engine, so the time that each
  /// poll takes is the time the plugin computed.
  pub(crate) async fn run<T>(self, call: impl Future<Output = wasmtime::Result<T>>) -> wasmtime::Result<T> {
    let mut call = pin!(call);
    let mut computed = Duration::ZERO;
    let metered = poll_fn(|cx| {
      let started = Instant::now();
      let polled = call.as_mut().poll(cx);
      computed += started.elapsed();
      if polled.is_pending() && computed >= self.cpu {
        let limit = humantime::format_duration(self.cpu);
        return Poll::Ready(Err(wasmtime::format_err!("it reached its CPU time limit of {limit}")));
      }
      polled
    });
    let Some(limit) = self.elapsed else {
      return metered.await;
    };
    tokio::time::timeout(limit, metered).await.unwrap_or_else(|_| {
      let limit = humantime::format_duration(limit);
      Err(wasmtime::format_err!("it did not finish within {limit}"))
    })
  }
}
