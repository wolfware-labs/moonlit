use std::future::{pending, ready};
use std::io::{self, Write};
use std::sync::mpsc;
use std::time::Duration;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use moonlit::render::Header;
use moonlit::render::json::JsonRenderer;
use moonlit::render::output::Output;
use moonlit::signal::spawn_watcher;
use moonlit_engine::logging::LogLevel;
use moonlit_engine::pipeline::{EventReceiver, event_channel};
use moonlit_engine::plugin::host::HostEventSink;
use tokio::runtime::Builder;
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
#[path = "../tests/support/fixtures.rs"]
mod fixtures;
#[cfg(unix)]
#[path = "../tests/support/isolated.rs"]
mod isolated;
#[cfg(unix)]
#[path = "../tests/support/sleeping.rs"]
mod sleeping;

struct Lines {
  count: usize,
  flushed: mpsc::Sender<usize>,
}

impl Write for Lines {
  fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
    for &byte in bytes {
      self.count += usize::from(byte == b'\n');
    }
    Ok(bytes.len())
  }

  fn flush(&mut self) -> io::Result<()> {
    self.flushed.send(self.count).unwrap();
    Ok(())
  }
}

fn print_to(writer: impl Write + Send + 'static, events: EventReceiver) -> Output {
  let header = Header::new(std::env::temp_dir(), "release.yml".into(), &[], None);
  Output::start(Box::new(JsonRenderer::new(writer)), header, events)
}

fn print_log_lines(c: &mut Criterion) {
  const LINES: usize = 2000;
  let rt = Builder::new_current_thread().enable_time().build().unwrap();
  c.bench_function("print_log_lines", |b| {
    b.iter(|| {
      let (sender, events) = event_channel();
      let (flushed, count) = mpsc::channel();
      let output = print_to(Lines { count: 0, flushed }, events);
      rt.block_on(async {
        for _ in 0..LINES {
          sender.log("compile", LogLevel::Info, "compiling");
          sender.ready().await;
        }
        // A sender outlives the end, as when a plugin still computes.
        let _plugin = sender.clone();
        sender.finish();
        assert!(output.finish(None, pending()).await);
      });
      assert_eq!(count.try_recv().unwrap(), LINES);
    });
  });
}

/// The final report blocks until released. A paused clock exercises the timeout without sleeping for five seconds.
fn wait_after_stop(c: &mut Criterion) {
  let rt = Builder::new_current_thread()
    .enable_time()
    .start_paused(true)
    .build()
    .unwrap();
  c.bench_function("wait_after_stop", |b| {
    b.iter_batched(
      || {
        let (sender, events) = event_channel();
        drop(sender);
        print_to(io::sink(), events)
      },
      |output| {
        let (release, blocked) = mpsc::sync_channel(0);
        let report = Box::new(move || blocked.recv().unwrap());
        assert!(!rt.block_on(output.finish(Some(report), ready(()))));
        release.send(()).unwrap();
      },
      BatchSize::PerIteration,
    );
  });
}

#[cfg(unix)]
fn cancel_running_step(c: &mut Criterion) {
  use std::process::Stdio;
  use tokio::io::{AsyncBufReadExt, BufReader};
  use tokio::process::Command;
  use tokio::time::timeout;

  const LIMIT: Duration = Duration::from_secs(60);
  let rt = Builder::new_current_thread().enable_all().build().unwrap();
  let (_dir, release) = sleeping::sleeping_release("demo");
  c.bench_function("cancel_running_step", |b| {
    b.iter_batched(
      || {
        let (command, dirs) = isolated::moonlit_process();
        rt.block_on(async {
          let mut child = Command::from(command)
            .args(["run", "--output", "plain", "-f"])
            .arg(&release)
            .stderr(Stdio::piped())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
          let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
          timeout(LIMIT, async {
            while let Some(line) = lines.next_line().await.unwrap() {
              if line.starts_with("Step 1/1") {
                return;
              }
            }
            panic!("stderr closed before the step started");
          })
          .await
          .expect("the step starts within a minute");
          (child, lines, dirs)
        })
      },
      |(mut child, mut lines, dirs)| {
        rt.block_on(async {
          isolated::interrupt(child.id().unwrap());
          timeout(LIMIT, async {
            let mut notice = false;
            while let Some(line) = lines.next_line().await.unwrap() {
              notice |= line.contains("Cancelling");
            }
            assert_eq!(child.wait().await.unwrap().code(), Some(4));
            assert!(notice);
          })
          .await
          .expect("the run stops within a minute");
        });
        dirs
      },
      BatchSize::PerIteration,
    );
  });
}

/// Runs last, because from here on Ctrl-C no longer ends this process.
fn watch_for_ctrl_c(c: &mut Criterion) {
  let runtime = || Builder::new_current_thread().enable_all().build().unwrap();
  let ended = runtime().block_on(async {
    let notice = spawn_watcher(CancellationToken::new());
    tokio::time::timeout(Duration::from_millis(100), notice.printed()).await
  });
  assert!(ended.is_err(), "the watcher ended at once, so it never listened");
  c.bench_function("watch_for_ctrl_c", |b| {
    b.iter_batched(
      runtime,
      |rt| {
        let notice = rt.block_on(async { spawn_watcher(CancellationToken::new()) });
        (rt, notice)
      },
      BatchSize::NumIterations(16),
    );
  });
}

#[cfg(unix)]
criterion_group!(
  benches,
  print_log_lines,
  wait_after_stop,
  cancel_running_step,
  watch_for_ctrl_c
);
#[cfg(not(unix))]
criterion_group!(benches, print_log_lines, wait_after_stop, watch_for_ctrl_c);
criterion_main!(benches);
