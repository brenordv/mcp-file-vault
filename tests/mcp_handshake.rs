//! Phase 3 acceptance + the ADR-0002 "stdout is sacred" guardrail.
//!
//! Spawns the real binary, performs the MCP initialize handshake over stdio, lists tools, and runs a
//! `vault_save` → `vault_get` round trip. Every line the server writes to stdout must parse as JSON
//! (clean JSON-RPC); diagnostics must go to stderr, never stdout.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{json, Value};

/// Write one JSON-RPC message as a single line.
fn send(stdin: &mut ChildStdin, message: &Value) -> Result<(), String> {
    let line = serde_json::to_string(message).map_err(|e| e.to_string())?;
    stdin
        .write_all(line.as_bytes())
        .and_then(|()| stdin.write_all(b"\n"))
        .and_then(|()| stdin.flush())
        .map_err(|e| format!("writing to server stdin: {e}"))
}

/// Read lines until the response with `id` arrives. Asserts every stdout line is valid JSON.
fn read_response(reader: &mut BufReader<ChildStdout>, id: i64) -> Result<Value, String> {
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("reading server stdout: {e}"))?;
        if n == 0 {
            return Err("server closed stdout before responding".to_string());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(trimmed).map_err(|e| {
            format!("NON-JSON line on stdout (stdout must be pure JSON-RPC): {trimmed:?} ({e})")
        })?;
        if value.get("id").and_then(Value::as_i64) == Some(id) {
            return Ok(value);
        }
        // Otherwise it's a notification or another message — keep scanning.
    }
}

/// Run the full handshake + round trip, returning an error string on any failed expectation.
fn run_exchange(stdin: &mut ChildStdin, reader: &mut BufReader<ChildStdout>) -> Result<(), String> {
    // 1) initialize
    send(
        stdin,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "smoke-test", "version": "0.0.0" }
            }
        }),
    )?;
    let init = read_response(reader, 1)?;
    let server_name = init["result"]["serverInfo"]["name"].as_str().unwrap_or("");
    if server_name != "vault-mcp" {
        return Err(format!("unexpected server name: {server_name:?}"));
    }
    if !init["result"]["capabilities"]["tools"].is_object() {
        return Err("server did not advertise tools capability".to_string());
    }

    // 2) initialized notification (no response)
    send(
        stdin,
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )?;

    // 3) tools/list
    send(
        stdin,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
    )?;
    let tools = read_response(reader, 2)?;
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .ok_or("tools/list missing tools array")?
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in ["vault_save", "vault_get", "vault_list", "vault_purge"] {
        if !names.contains(&expected) {
            return Err(format!("tool {expected} missing from {names:?}"));
        }
    }

    // 4) vault_save round trip
    send(
        stdin,
        &json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {
                "name": "vault_save",
                "arguments": { "name": "note", "content": "hello", "summary": "a note", "project": "smoke" }
            }
        }),
    )?;
    let saved = read_response(reader, 3)?;
    let version = saved["result"]["structuredContent"]["version"].as_i64();
    if version != Some(1) {
        return Err(format!("expected version 1, got {saved}"));
    }

    // 5) vault_get round trip
    send(
        stdin,
        &json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": { "name": "vault_get", "arguments": { "name": "note", "project": "smoke" } }
        }),
    )?;
    let got = read_response(reader, 4)?;
    let content = got["result"]["structuredContent"]["content"].as_str();
    if content != Some("hello") {
        return Err(format!("expected content 'hello', got {got}"));
    }

    Ok(())
}

#[test]
fn initialize_list_tools_and_round_trip_over_stdio() {
    let home = tempfile::tempdir().expect("tempdir");

    let mut child: Child = Command::new(env!("CARGO_BIN_EXE_vault-mcp"))
        .env("VAULT_MCP_HOME", home.path())
        .env("VAULT_MCP_PROJECT", "smoke")
        .env("VAULT_MCP_LOG", "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn vault-mcp");

    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");

    // Run the exchange on a worker thread so a protocol stall can't hang the test forever.
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let result = run_exchange(&mut stdin, &mut reader);
        // Closing stdin signals the server to shut down.
        drop(stdin);
        tx.send(result).ok();
    });

    let outcome = rx.recv_timeout(Duration::from_secs(30));
    let _ = child.kill();
    let _ = child.wait();
    let _ = worker.join();

    match outcome {
        Ok(Ok(())) => {}
        Ok(Err(e)) => panic!("handshake failed: {e}"),
        Err(_) => panic!("timed out waiting for the MCP server"),
    }
}
