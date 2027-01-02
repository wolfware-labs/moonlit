use std::io;
use std::time::Duration;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};

pub(crate) fn thread_cpu_time() -> io::Result<Duration> {
  let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
  // SAFETY: the handle of the current thread is always valid, and each pointer is to a local that outlives the call.
  let read = unsafe {
    GetThreadTimes(
      GetCurrentThread(),
      &raw mut created,
      &raw mut exited,
      &raw mut kernel,
      &raw mut user,
    )
  };
  if read == 0 {
    return Err(io::Error::last_os_error());
  }
  Ok(used(kernel, user))
}

fn used(kernel: FILETIME, user: FILETIME) -> Duration {
  duration(kernel) + duration(user)
}

/// A `FILETIME` that holds an amount of time counts units of 100 nanoseconds.
fn duration(time: FILETIME) -> Duration {
  let units = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
  Duration::from_nanos(units * 100)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_file_time_counts_units_of_100_nanoseconds_in_two_halves() {
    let time = FILETIME {
      dwLowDateTime: 3,
      dwHighDateTime: 1,
    };
    assert_eq!(duration(time), Duration::from_nanos(429_496_729_900));
  }

  #[test]
  fn kernel_and_user_time_both_count() {
    let kernel = FILETIME {
      dwLowDateTime: 3,
      dwHighDateTime: 1,
    };
    let user = FILETIME {
      dwLowDateTime: 5,
      dwHighDateTime: 2,
    };
    assert_eq!(used(kernel, user), Duration::from_nanos(1_288_490_189_600));
  }
}
