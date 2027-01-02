use rustix::time::{ClockId, DynamicClockId, clock_gettime_dynamic};
use std::io;
use std::time::Duration;

/// Uses the call that returns an error, since `clock_gettime` panics on one.
pub(crate) fn thread_cpu_time() -> io::Result<Duration> {
  let time = clock_gettime_dynamic(DynamicClockId::Known(ClockId::ThreadCPUTime))?;
  Duration::try_from(time).map_err(io::Error::other)
}
