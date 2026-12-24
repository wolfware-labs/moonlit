use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Value, json};

/// Hold each batch of distinct version lookups until all are waiting, then reply in reverse name order.
pub struct GatedRegistry {
  uri: String,
  address: SocketAddr,
  gate: Arc<Mutex<Gate>>,
  listener: Option<JoinHandle<()>>,
}

struct Gate {
  batch: usize,
  remaining: HashSet<String>,
  waiting: BTreeMap<String, TcpStream>,
  peak: usize,
  closed: bool,
}

impl GatedRegistry {
  pub fn start(names: &[String], batch: usize) -> Self {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let gate = Arc::new(Mutex::new(Gate {
      batch,
      remaining: names.iter().cloned().collect(),
      waiting: BTreeMap::new(),
      peak: 0,
      closed: false,
    }));
    let hits = Arc::new(hits(names));
    let shared = Arc::clone(&gate);
    let listener = thread::spawn(move || {
      for stream in listener.incoming().map_while(Result::ok) {
        if shared.lock().unwrap().closed {
          break;
        }
        let (hits, gate) = (Arc::clone(&hits), Arc::clone(&shared));
        thread::spawn(move || serve(stream, &hits, &gate));
      }
    });
    Self {
      uri: format!("http://{address}"),
      address,
      gate,
      listener: Some(listener),
    }
  }

  pub fn uri(&self) -> &str {
    &self.uri
  }

  pub fn peak(&self) -> usize {
    self.gate.lock().unwrap().peak
  }
}

impl Drop for GatedRegistry {
  fn drop(&mut self) {
    self.gate.lock().unwrap().closed = true;
    // Wake the listener if it is waiting in accept.
    let _ = TcpStream::connect(self.address);
    if let Some(listener) = self.listener.take() {
      let _ = listener.join();
    }
  }
}

impl Gate {
  fn hold(&mut self, name: &str, stream: TcpStream) {
    let Some(name) = self.remaining.take(name) else {
      answer(stream, "404 Not Found", &Value::Null);
      return;
    };
    self.waiting.insert(name, stream);
    self.peak = self.peak.max(self.waiting.len());
    if self.waiting.len() == self.batch || self.remaining.is_empty() {
      while let Some((name, stream)) = self.waiting.pop_last() {
        answer(stream, "200 OK", &version_of(&name));
      }
    }
  }
}

fn serve(stream: TcpStream, hits: &Value, gate: &Mutex<Gate>) {
  let Some(request) = graphql_request(&stream) else {
    answer(stream, "404 Not Found", &Value::Null);
    return;
  };
  match request["variables"]["name"].as_str() {
    Some(name) => gate.lock().unwrap().hold(name, stream),
    None => answer(stream, "200 OK", hits),
  }
}

fn graphql_request(stream: &TcpStream) -> Option<Value> {
  const MAX_REQUEST: usize = 16 * 1024;

  stream.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
  let mut reader = BufReader::new(stream.take(MAX_REQUEST as u64));
  let mut line = String::new();
  reader.read_line(&mut line).ok()?;
  if !line.starts_with("POST /graphql ") {
    return None;
  }
  let mut length = None;
  loop {
    line.clear();
    reader.read_line(&mut line).ok()?;
    if line == "\r\n" {
      break;
    }
    let (name, value) = line.split_once(':')?;
    if name.eq_ignore_ascii_case("content-length") {
      length = Some(value.trim().parse::<usize>().ok()?);
    }
  }
  let mut body = vec![0; length.filter(|&n| n <= MAX_REQUEST)?];
  reader.read_exact(&mut body).ok()?;
  serde_json::from_slice(&body).ok()
}

/// A client that has gone away cannot read its answer, which its own error reports.
fn answer(mut stream: TcpStream, status: &str, body: &Value) {
  let body = body.to_string();
  let _ = write!(
    stream,
    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
    body.len()
  );
}

fn hits(names: &[String]) -> Value {
  let items: Vec<Value> = names
    .iter()
    .map(|name| json!({ "orgSlug": "acme", "name": name, "description": null, "latestVersion": "1.0.0", "status": "VERIFIED" }))
    .collect();
  json!({ "data": { "packages": { "items": items, "cursor": null } } })
}

fn version_of(name: &str) -> Value {
  json!({ "data": { "packageVersion": {
    "version": "1.0.0", "worldVersion": "moonlit:plugin@0.4.0", "status": "VERIFIED",
    "middlewares": [{ "name": format!("mw-{name}"), "description": null }]
  } } })
}
