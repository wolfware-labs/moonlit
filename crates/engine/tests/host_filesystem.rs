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

/// Runs `op` on `path` and requires the host itself to refuse it.
async fn assert_refused(p: &mut PluginInstance, op: &str, path: &str) {
  let reason = if op == "raw-open" { RAW_REFUSED } else { REFUSED };
  let (ok, detail) = probe(p, op, path).await;
  assert!(
    !ok && detail.contains(reason),
    "{op} {path} must be refused by the host, got: {detail}"
  );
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
    assert_refused(&mut p, "read", path).await;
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
    assert_refused(&mut p, "raw-open", &path).await;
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
    assert_refused(&mut p, "read", path).await;
  }
}

/// A link is followed as long as it stays inside, so the refusals below are about where it leads.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn follows_a_link_that_stays_inside_the_folder() {
  let sb = sandbox();
  std::fs::create_dir(sb.work.join("sub")).unwrap();
  std::fs::write(sb.work.join("sub/deep.txt"), "deep").unwrap();
  std::os::unix::fs::symlink("sub", sb.work.join("inner")).unwrap();
  std::os::unix::fs::symlink("inside.txt", sb.work.join("alias.txt")).unwrap();
  let mut p = plugin(&sb.work, FilesystemAccess::ReadWrite).await;
  assert_eq!(probe(&mut p, "read", "inner/deep.txt").await, (true, "deep".to_string()));
  assert_eq!(
    probe(&mut p, "raw-open", "inner/deep.txt").await,
    (true, "opened".to_string())
  );
  let (ok, detail) = probe(&mut p, "write", "alias.txt").await;
  assert!(ok, "a write through a link that stays inside must work: {detail}");
  assert_eq!(
    std::fs::read_to_string(sb.work.join("inside.txt")).unwrap(),
    "written by the plugin"
  );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn refuses_a_path_through_a_folder_link_that_leaves_the_folder() {
  let sb = sandbox();
  std::os::unix::fs::symlink("..", sb.work.join("up")).unwrap();
  std::os::unix::fs::symlink(sb.work.parent().unwrap(), sb.work.join("up-absolute")).unwrap();
  let mut p = plugin(&sb.work, FilesystemAccess::ReadWrite).await;
  for path in ["up/outside.txt", "up-absolute/outside.txt"] {
    assert_refused(&mut p, "read", path).await;
    assert_refused(&mut p, "raw-open", path).await;
  }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn refuses_a_write_through_a_link_that_leaves_the_folder() {
  let sb = sandbox();
  let beside = sb.work.parent().unwrap();
  std::os::unix::fs::symlink("..", sb.work.join("up")).unwrap();
  std::os::unix::fs::symlink(beside, sb.work.join("up-absolute")).unwrap();
  std::os::unix::fs::symlink("../outside.txt", sb.work.join("existing.txt")).unwrap();
  std::os::unix::fs::symlink("../made.txt", sb.work.join("dangling.txt")).unwrap();
  let mut p = plugin(&sb.work, FilesystemAccess::ReadWrite).await;
  for path in [
    "up/outside.txt",
    "up/made.txt",
    "up-absolute/outside.txt",
    "up-absolute/made.txt",
    "existing.txt",
    "dangling.txt",
  ] {
    assert_refused(&mut p, "write", path).await;
  }
  assert_eq!(std::fs::read_to_string(&sb.outside).unwrap(), "outside");
  assert!(!beside.join("made.txt").exists());
}

/// On Windows the host also splits a guest path at `\`, and a drive prefix names another root. The test plugin reads
/// the path as JSON text, so each `\` reaches the host doubled, which Windows reads as one separator.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn refuses_a_windows_path_that_leaves_the_folder() {
  let sb = sandbox();
  std::fs::create_dir(sb.work.join("sub")).unwrap();
  std::fs::write(sb.work.join(r"sub\deep.txt"), "deep").unwrap();
  let mut p = plugin(&sb.work, FilesystemAccess::ReadWrite).await;
  assert_eq!(
    probe(&mut p, "read", r"sub\deep.txt").await,
    (true, "deep".to_string()),
    "the host must read a backslash as a separator, or the refusals below prove nothing"
  );
  for path in [r"..\outside.txt", r"sub\..\..\outside.txt", r"sub/..\../outside.txt"] {
    assert_refused(&mut p, "read", path).await;
    assert_refused(&mut p, "raw-open", path).await;
    assert_refused(&mut p, "write", path).await;
  }
  let outside = sb.outside.to_str().unwrap();
  for path in [outside, r"\inside.txt", r"C:inside.txt"] {
    assert_refused(&mut p, "raw-open", path).await;
  }
  // A drive prefix behind another component is an invalid name, not a parent step, so only the refusal is pinned.
  for path in [format!(r".\{outside}"), format!(r"sub\{outside}")] {
    let (ok, detail) = probe(&mut p, "raw-open", &path).await;
    assert!(!ok, "{path} must not reach the drive, got: {detail}");
  }
  assert_eq!(std::fs::read_to_string(&sb.outside).unwrap(), "outside");
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_inside_the_folder_with_read_write() {
  let sb = sandbox();
  let mut p = plugin(&sb.work, FilesystemAccess::ReadWrite).await;
  let (ok, detail) = probe(&mut p, "write", "made.txt").await;
  assert!(ok, "read-write must allow a write inside the folder: {detail}");
  assert_eq!(
    std::fs::read_to_string(sb.work.join("made.txt")).unwrap(),
    "written by the plugin"
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn read_only_refuses_a_write_to_a_new_or_an_existing_file() {
  let sb = sandbox();
  let mut p = plugin(&sb.work, FilesystemAccess::ReadOnly).await;
  for path in ["denied.txt", "inside.txt"] {
    assert_refused(&mut p, "write", path).await;
  }
  assert!(!sb.work.join("denied.txt").exists());
  assert_eq!(
    std::fs::read_to_string(sb.work.join("inside.txt")).unwrap(),
    "inside",
    "a refused write must not truncate the file first"
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_a_write_outside_the_folder() {
  let sb = sandbox();
  let mut p = plugin(&sb.work, FilesystemAccess::ReadWrite).await;
  assert_refused(&mut p, "write", "../escaped.txt").await;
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
