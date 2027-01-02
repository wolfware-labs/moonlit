use crate::engine::cpu_clock::thread_cpu_time;
use std::future::poll_fn;
use std::io;
use std::pin::pin;
use std::task::Poll;
use std::time::Duration;

/// How long one call into a plugin may take. A call that reaches a limit fails, and its plugin cannot be used again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallLimits {
  /// The CPU time a call may use on the threads that poll it, host functions included. Waiting does not count, and
  /// neither does work on other threads or in the programs the plugin starts.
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
  /// Runs `call` until it ends or reaches a limit. A plugin yields at every tick of the engine, so the limit is checked
  /// however long it computes.
  pub(crate) fn run<T>(self, call: impl Future<Output = wasmtime::Result<T>>) -> impl Future<Output = wasmtime::Result<T>> {
    self.run_on(thread_cpu_time, call)
  }

  /// The next poll may run on another thread, whose clock shows another time. So only the difference within a poll counts.
  async fn run_on<T>(
    self,
    cpu_clock: impl Fn() -> io::Result<Duration>,
    call: impl Future<Output = wasmtime::Result<T>>,
  ) -> wasmtime::Result<T> {
    let cpu_time = || cpu_clock().map_err(|e| wasmtime::format_err!("cannot read the CPU time it used: {e}"));
    let mut call = pin!(call);
    let mut computed = Duration::ZERO;
    let metered = poll_fn(|cx| {
      let started = cpu_time()?;
      if let Poll::Ready(result) = call.as_mut().poll(cx) {
        return Poll::Ready(result);
      }
      computed += cpu_time()?.saturating_sub(started);
      if computed >= self.cpu {
        let limit = humantime::format_duration(self.cpu);
        return Poll::Ready(Err(wasmtime::format_err!("it reached its CPU time limit of {limit}")));
      }
      Poll::Pending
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

#[cfg(test)]
mod tests {
  use super::*;
  use std::cell::{Cell, RefCell};

  const TEN_MILLIS: CallLimits = CallLimits {
    cpu: Duration::from_millis(10),
    elapsed: None,
  };

  /// A CPU clock that shows these milliseconds, one per reading. `None` is a reading that fails.
  fn clock<const N: usize>(readings: [Option<u64>; N]) -> impl Fn() -> io::Result<Duration> {
    let readings = RefCell::new(readings.into_iter());
    move || {
      let reading = readings.borrow_mut().next().expect("no more readings of the clock");
      reading
        .map(Duration::from_millis)
        .ok_or_else(|| io::ErrorKind::Unsupported.into())
    }
  }

  /// A call that is pending for this many polls and then returns how often it was polled.
  async fn pending_for(polls: u32) -> wasmtime::Result<u32> {
    for _ in 0..polls {
      tokio::task::yield_now().await;
    }
    Ok(polls + 1)
  }

  fn mark_started(started: &Cell<bool>) -> impl Future<Output = wasmtime::Result<()>> {
    poll_fn(move |_| {
      started.set(true);
      Poll::Ready(Ok(()))
    })
  }

  #[tokio::test]
  async fn the_cpu_time_of_every_poll_adds_up_to_the_limit() {
    let cpu_clock = clock([Some(0), Some(4), Some(4), Some(8), Some(8), Some(10)]);
    let error = TEN_MILLIS.run_on(cpu_clock, pending_for(9)).await.unwrap_err();
    assert_eq!(error.to_string(), "it reached its CPU time limit of 10ms");
  }

  #[tokio::test]
  async fn a_call_that_moves_to_another_thread_pays_for_its_own_polls_alone() {
    let cpu_clock = clock([Some(0), Some(4), Some(90_000), Some(90_004), Some(1), Some(2), Some(7)]);
    assert_eq!(TEN_MILLIS.run_on(cpu_clock, pending_for(3)).await.unwrap(), 4);
  }

  #[tokio::test]
  async fn a_call_does_not_start_when_the_cpu_clock_fails() {
    let started = Cell::new(false);
    let error = TEN_MILLIS.run_on(clock([None]), mark_started(&started)).await.unwrap_err();
    assert_eq!(error.to_string(), "cannot read the CPU time it used: unsupported");
    assert!(!started.get());

    TEN_MILLIS.run_on(clock([Some(0)]), mark_started(&started)).await.unwrap();
    assert!(started.get());
  }

  #[tokio::test]
  async fn a_call_ends_when_the_cpu_clock_fails_after_a_poll() {
    let error = TEN_MILLIS.run_on(clock([Some(0), None]), pending_for(1)).await.unwrap_err();
    assert_eq!(error.to_string(), "cannot read the CPU time it used: unsupported");
  }

  #[test]
  fn a_call_defaults_to_fifteen_minutes_of_cpu_time_and_no_elapsed_limit() {
    assert_eq!(
      CallLimits::default(),
      CallLimits {
        cpu: Duration::from_mins(15),
        elapsed: None,
      }
    );
  }

  #[tokio::test]
  async fn a_call_that_finishes_on_the_poll_that_reaches_the_cpu_limit_keeps_its_result() {
    let limits = CallLimits {
      cpu: Duration::ZERO,
      elapsed: None,
    };
    let result = limits.run(std::future::ready(Ok(1))).await;
    assert_eq!(result.unwrap(), 1);
  }

  #[tokio::test]
  async fn time_a_poll_spends_off_the_cpu_does_not_count() {
    let limits = CallLimits {
      cpu: Duration::from_millis(100),
      elapsed: None,
    };
    let result = limits
      .run(async {
        std::thread::sleep(Duration::from_millis(300));
        tokio::task::yield_now().await;
        Ok(1)
      })
      .await;
    assert_eq!(result.unwrap(), 1);
  }
}
