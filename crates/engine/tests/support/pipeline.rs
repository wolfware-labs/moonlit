use std::path::{Path, PathBuf};

use moonlit_engine::pipeline::PipelineOptions;
use moonlit_engine::pipeline::manifest::PipelineManifest;

pub fn fixture(name: &str) -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

pub fn fixture_url(name: &str) -> String {
  format!("file://{}", fixture(name).display())
}

pub fn manifest(yaml: &str) -> PipelineManifest {
  PipelineManifest {
    working_dir: std::env::temp_dir(),
    file_name: "release.yml".to_string(),
    content: yaml.to_string(),
  }
}

pub fn opts() -> PipelineOptions {
  PipelineOptions {
    stages_filter: vec![],
    cli_args: vec![],
    step_timeout: None,
    offline: false,
  }
}
