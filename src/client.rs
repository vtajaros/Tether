use serde_json::{Map, Value};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;
use uuid::Uuid;

pub fn send_request(
    socket_path: &Path,
    op: &str,
    mut fields: Map<String, Value>,
) -> Result<Value, String> {
    let mut stream = UnixStream::connect(socket_path).map_err(|e| {
        format!(
            "failed to connect to tether daemon at {}: {e} (is `tether daemon` running?)",
            socket_path.display()
        )
    })?;

    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let req_id = Uuid::now_v7().to_string();
    fields.insert("op".to_string(), Value::String(op.to_string()));
    fields.insert("req_id".to_string(), Value::String(req_id.clone()));

    let mut payload = serde_json::to_string(&Value::Object(fields))
        .map_err(|e| format!("failed to encode request: {e}"))?;
    payload.push('\n');

    stream
        .write_all(payload.as_bytes())
        .and_then(|_| stream.flush())
        .map_err(|e| format!("failed to write request to daemon: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("failed to read daemon response: {e}"))?;
        if n == 0 {
            return Err("daemon closed connection before sending response".to_string());
        }
        let val: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if val.get("type").and_then(Value::as_str) != Some("response") {
            continue;
        }
        if val.get("req_id").and_then(Value::as_str) != Some(req_id.as_str()) {
            continue;
        }
        if val.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(val.get("data").cloned().unwrap_or(Value::Null));
        } else {
            let err = val
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown daemon error");
            return Err(err.to_string());
        }
    }
}

pub fn watch_stream(socket_path: &Path) -> Result<(), String> {
    let stream = UnixStream::connect(socket_path).map_err(|e| {
        format!(
            "failed to connect to tether daemon at {}: {e} (is `tether daemon` running?)",
            socket_path.display()
        )
    })?;

    let mut reader = BufReader::new(stream);
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut line = String::new();

    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("watch read error: {e}"))?;
        if n == 0 {
            break;
        }
        if let Err(e) = out.write_all(line.as_bytes()).and_then(|_| out.flush()) {
            if e.kind() == io::ErrorKind::BrokenPipe {
                break;
            }
            return Err(format!("watch stdout error: {e}"));
        }
    }
    Ok(())
}
