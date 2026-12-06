//! The filesystem grant: a plugin sees the working directory and nothing
//! above or beside it, and writes only under `read-write`.

use std::path::Path;
use std::sync::Arc;

use moonlit_engine::pipeline::config::{FilesystemAccess, Permissions};
use moonlit_engine::plugin::host::{NullSink, ReleaseContext};
use moonlit_engine::plugin::{Plugin, PluginInstance, PluginInstanceConfig};
use serde_json::json;

const FIXTURE: &[u8] = include_bytes!("fixtures/test_plugin_fs.wasm");

/// A working directory with `inside.txt`, next to a file the plugin must never reach.
struct Sandbox {
  _root: tempfile::TempDir,
  work: std::path::PathBuf,
  outside: std::path::PathBuf,
}

fn sandbox() -> Sandbox {
  let root = tempfile::tempdir().unwrap();
  let work = root.path().join("work");
  std::fs::create_dir(&work).unwrap();
  std::fs::write(work.join("inside.txt"), "inside").unwrap();
  let outside = root.path().join("outside.txt");
  std::fs::write(&outside, "outside").unwrap();
  Sandbox {
    _root: root,
    work,
    outside,
  }
}

async fn plugin(work: &Path, access: FilesystemAccess) -> PluginInstance {
  let cfg = PluginInstanceConfig {
    working_directory: work.to_path_buf(),
    permissions: Permissions {
      network: vec![],
      exec: vec![],
      env: vec![],
      filesystem: access,
    },
    config_view: json!({}),
    env_snapshot: vec![],
  };
  let eng = moonlit_engine::engine::Engine::try_default().unwrap();
  Plugin::instantiate(&eng, FIXTURE, cfg, Arc::new(NullSink)).await.unwrap()
}

/// Runs `fs-probe` (`read`, `write`) or `fs-raw-open` (`raw-open`, the path goes to
/// `wasi:filesystem` as written) and returns whether the file operation succeeded and its detail.
async fn probe(p: &mut PluginInstance, op: &str, path: &str) -> (bool, String) {
  let middleware = if op == "raw-open" { "fs-raw-open" } else { "fs-probe" };
  let ctx = ReleaseContext {
    working_directory: "/work".to_string(),
    step_name: "probe".to_string(),
  };
  let r = p.execute(middleware, ctx, &json!({ "op": op, "path": path })).await.unwrap();
  assert!(r.successful, "{middleware} itself must run: {r:?}");
  let get = |key: &str| r.output.iter().find(|(k, _)| k == key).unwrap().1.clone();
  (
    get("ok") == json!(true),
    get("detail").as_str().unwrap_or_default().to_string(),
  )
}

/// A path as a guest sees it: forward slashes on every OS.
fn guest_path(p: &Path) -> String {
  p.to_string_lossy().replace('\\', "/")
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_a_file_inside_the_folder() {
  let sb = sandbox();
  let mut p = plugin(&sb.work, FilesystemAccess::ReadOnly).await;
  assert_eq!(probe(&mut p, "read", "inside.txt").await, (true, "inside".to_string()));
}

/// The libc of a guest reports "not permitted" (WASI errno 63) when the host refuses a path;
/// "no such file" means the host never judged it, so a refusal test must name the first.
const REFUSED: &str = "not permitted";

/// The same refusal on the `fs-raw-open` path, where the guest prints `wasi:filesystem`'s
/// `error-code` and its name is `not-permitted`.
const RAW_REFUSED: &str = "not-permitted";

#[tokio::test(flavor = "multi_thread")]
async fn refuses_a_parent_path() {
  let sb = sandbox();
  std::fs::create_dir(sb.work.join("sub")).unwrap();
  let mut p = plugin(&sb.work, FilesystemAccess::ReadWrite).await;
  assert_eq!(
    probe(&mut p, "read", "sub/../inside.txt").await,
    (true, "inside".to_string()),
    "a parent step that stays inside the folder is fine"
  );
  for path in ["../outside.txt", "sub/../../outside.txt"] {
    let (ok, detail) = probe(&mut p, "read", path).await;
    assert!(
      !ok && detail.contains(REFUSED),
      "{path} must be refused by the host, got: {detail}"
    );
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_a_rooted_path_sent_straight_to_the_host() {
  let sb = sandbox();
  let mut p = plugin(&sb.work, FilesystemAccess::ReadWrite).await;
  assert_eq!(probe(&mut p, "raw-open", "inside.txt").await, (true, "opened".to_string()));
  for path in [
    guest_path(&sb.outside),
    "/inside.txt".to_string(),
    "../outside.txt".to_string(),
  ] {
    let (ok, detail) = probe(&mut p, "raw-open", &path).await;
    assert!(
      !ok && detail.contains(RAW_REFUSED),
      "{path} must be refused by the host, got: {detail}"
    );
  }
}

/// Through the guest's libc an absolute path is read against the preopen, so it can only
/// ever name something inside the folder.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_absolute_path_through_the_guest_stays_inside_the_folder() {
  let sb = sandbox();
  let decoy = sb.work.join(sb.outside.strip_prefix("/").unwrap());
  std::fs::create_dir_all(decoy.parent().unwrap()).unwrap();
  std::fs::write(&decoy, "decoy").unwrap();
  let mut p = plugin(&sb.work, FilesystemAccess::ReadWrite).await;
  assert_eq!(
    probe(&mut p, "read", &guest_path(&sb.outside)).await,
    (true, "decoy".to_string()),
    "the absolute path must resolve under the working directory, not on the host"
  );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn refuses_a_symlink_that_leaves_the_folder() {
  let sb = sandbox();
  std::os::unix::fs::symlink(&sb.outside, sb.work.join("absolute.txt")).unwrap();
  std::os::unix::fs::symlink("../outside.txt", sb.work.join("relative.txt")).unwrap();
  let mut p = plugin(&sb.work, FilesystemAccess::ReadWrite).await;
  for path in ["absolute.txt", "relative.txt"] {
    let (ok, detail) = probe(&mut p, "read", path).await;
    assert!(
      !ok && detail.contains(REFUSED),
      "{path} must be refused by the host, got: {detail}"
    );
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_inside_the_folder_only_with_read_write() {
  let sb = sandbox();
  let mut p = plugin(&sb.work, FilesystemAccess::ReadWrite).await;
  let (ok, detail) = probe(&mut p, "write", "made.txt").await;
  assert!(ok, "read-write must allow a write inside the folder: {detail}");
  assert_eq!(
    std::fs::read_to_string(sb.work.join("made.txt")).unwrap(),
    "written by the plugin"
  );

  let mut ro = plugin(&sb.work, FilesystemAccess::ReadOnly).await;
  let (ok, detail) = probe(&mut ro, "write", "denied.txt").await;
  assert!(!ok, "read-only must refuse a write, got: {detail}");
  assert!(!sb.work.join("denied.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_a_write_outside_the_folder() {
  let sb = sandbox();
  let mut p = plugin(&sb.work, FilesystemAccess::ReadWrite).await;
  let (ok, detail) = probe(&mut p, "write", "../escaped.txt").await;
  assert!(
    !ok && detail.contains(REFUSED),
    "a write through a parent path must be refused, got: {detail}"
  );
  assert!(!sb.work.parent().unwrap().join("escaped.txt").exists());
  assert_eq!(std::fs::read_to_string(&sb.outside).unwrap(), "outside");
}

#[tokio::test(flavor = "multi_thread")]
async fn grants_nothing_when_access_is_none() {
  let sb = sandbox();
  let mut p = plugin(&sb.work, FilesystemAccess::None).await;
  let (ok, detail) = probe(&mut p, "read", "inside.txt").await;
  assert!(!ok, "no grant means no folder, got: {detail}");
  // Asked for directly, the host lists no preopen at all, not an empty or another one.
  let (ok, detail) = probe(&mut p, "raw-open", "inside.txt").await;
  assert!(!ok && detail == "no preopen", "no grant means no preopen, got: {detail}");
}
