//! The CPU time of the calling thread: the time it ran on a processor, in the program and in the kernel. Time in which
//! it waited, and the work of other threads and processes, are not part of it.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(crate) use crate::engine::cpu_clock::unix::thread_cpu_time;
#[cfg(windows)]
pub(crate) use crate::engine::cpu_clock::windows::thread_cpu_time;

#[cfg(test)]
mod tests {
  use super::*;
  use std::thread;
  use std::time::{Duration, Instant};

  /// Computes until the calling thread has used `amount` more CPU time.
  fn compute(amount: Duration) {
    let target = thread_cpu_time().unwrap() + amount;
    let deadline = Instant::now() + Duration::from_secs(60);
    while thread_cpu_time().unwrap() < target {
      assert!(Instant::now() < deadline, "the clock does not count the work of its thread");
    }
  }

  #[test]
  fn only_the_work_of_the_calling_thread_counts() {
    let before = thread_cpu_time().unwrap();
    thread::spawn(|| compute(Duration::from_millis(400))).join().unwrap();
    let used = thread_cpu_time().unwrap().checked_sub(before).unwrap();
    assert!(used < Duration::from_millis(100), "{used:?}");
  }
}
