use moonlit_engine::pipeline::{EventReceiver, PipelineEvent};

pub fn drain(rx: &mut EventReceiver) -> Vec<PipelineEvent> {
  let mut out = Vec::new();
  while let Ok(event) = rx.try_recv() {
    out.push(event);
  }
  out
}
