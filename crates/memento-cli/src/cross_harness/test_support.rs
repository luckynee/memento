use crate::Cli;
use crate::cross_harness::transcript::item;
use chrono::Utc;
use clap::Parser;
use memento_core::protocol::{IngestItem, Role, ToolCall};
use serde_json::{Value, json};
use std::io::BufReader;
use std::io::{BufRead, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::thread;
pub(super) fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

pub(super) fn mock(responses: Vec<&'static str>) -> (String, thread::JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let thread = thread::spawn(move || {
        let mut requests = Vec::new();
        for response in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut length = 0;
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            requests.push(serde_json::from_slice(&body).unwrap_or(Value::Null));
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
        }
        requests
    });
    (address, thread)
}

pub(super) fn cli(url: &str) -> Cli {
    Cli::try_parse_from(["memento", "--url", url, "health"]).unwrap()
}

pub(super) fn recall_item(
    id: &str,
    role: Role,
    text: &str,
    injected: bool,
    tool: Option<&str>,
) -> IngestItem {
    let mut built = item(id.into(), Utc::now(), role, text.into(), injected);
    built.tool = tool.map(|name| ToolCall {
        name: name.into(),
        input: json!({}),
        output: Some("ok".into()),
        ok: true,
    });
    built
}

pub(super) const ECHO_NOTE: &str = "Remember we decided the storage backend is SQLite in native mode and Qdrant in docker mode, with embedding model snowflake arctic embed small.";
pub(super) const NEW_WORK_NOTE: &str = "Implemented the echo tokenizer in crates memento core and added fixture tests for the parity suite across rust and typescript, storage backend unchanged.";

pub(super) const DIGEST_FACTS: &str = "The storage backend is SQLite for native mode and Qdrant for docker mode. Embedding model snowflake arctic embed small with migration from qdrant to sqlite.";

pub(super) fn recall_turn(output: Option<&str>) -> Vec<IngestItem> {
    let mut tool = recall_item(
        "t1",
        Role::Tool,
        "",
        false,
        Some("mcp__memento__memory_search"),
    );
    tool.tool.as_mut().unwrap().output = output.map(str::to_owned);
    vec![
        recall_item("u1", Role::User, "question", false, None),
        tool,
        recall_item("a1", Role::Assistant, ECHO_NOTE, false, None),
        recall_item("a2", Role::Assistant, NEW_WORK_NOTE, false, None),
    ]
}
