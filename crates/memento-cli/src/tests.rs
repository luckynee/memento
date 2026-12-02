use super::*;
use std::io::{self, Read, Write};
use std::time::Duration;

use clap::CommandFactory;
use clap::Parser;
use memento_core::key::render_keyed_note;
use memento_core::protocol::{IngestRequest, Scope, SearchResponse};
use memento_core::reference::{format_continuation, format_digest, format_search};
use reqwest::Method;
use reqwest::blocking::{Client, Request};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Cursor};
use std::net::TcpListener;
use std::thread;

fn parse(args: &[&str]) -> Cli {
    Cli::try_parse_from(std::iter::once("memento").chain(args.iter().copied())).unwrap()
}

fn request(args: &[&str]) -> Request {
    build_request(&Client::new(), &parse(args), None).unwrap()
}

fn body(request: &Request) -> Value {
    serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap()
}

#[test]
fn help_describes_commands_and_arguments() {
    fn assert_descriptions(command: &clap::Command) {
        for argument in command.get_arguments() {
            assert!(
                argument
                    .get_help()
                    .is_some_and(|help| !help.to_string().trim().is_empty()),
                "{}: {} has no help",
                command.get_name(),
                argument.get_id()
            );
        }
        for subcommand in command.get_subcommands() {
            assert!(
                subcommand
                    .get_about()
                    .is_some_and(|about| !about.to_string().trim().is_empty()),
                "{} has no description",
                subcommand.get_name()
            );
            assert_descriptions(subcommand);
        }
    }

    let mut command = Cli::command();
    let help = command.render_long_help().to_string();
    for description in [
        "Check daemon health",
        "Show memory counts by kind",
        "Manage sessions and lineage",
        "Search stored memories",
        "Show a session digest",
        "Delete matching memories",
        "Ingest transcript items",
    ] {
        assert!(help.contains(description), "missing {description}");
    }
    let sessions_help = command
        .find_subcommand_mut("sessions")
        .unwrap()
        .render_long_help()
        .to_string();
    for description in [
        "List registered sessions",
        "Link a child session to a parent",
        "Show session ancestors",
    ] {
        assert!(sessions_help.contains(description), "missing {description}");
    }
    assert_descriptions(&Cli::command());
}

#[test]
fn renders_sorted_stats_and_ignores_extra_fields() {
    let cli = parse(&["stats", "--harness", "h"]);
    let output = render(
        &cli.command,
        r#"{"total":12,"by_kind":{"user_request":6,"command":2,"assistant_note":4},"extra":true}"#,
    )
    .unwrap();
    assert_eq!(
        output,
        "total  12\n  assistant_note  4\n  command         2\n  user_request    6"
    );
    assert_eq!(
        render(&cli.command, r#"{"total":0,"by_kind":{}}"#).unwrap(),
        "total  0"
    );
    assert!(render(&cli.command, r#"{"total":0,"by_kind":[]}"#).is_err());
}

#[test]
fn search_output_preserves_full_hit_text_on_one_line() {
    let cli = parse(&["search", "sandbox"]);
    let preamble = "é".repeat(210);
    let text = format!("{preamble}\nits sandbox key prefix is\tTEST_");
    let response = json!({
        "hits": [{
            "id": "00000000-0000-0000-0000-000000000001",
            "score": 0.75,
            "kind": "decision",
            "text": text,
            "harness": "claude",
            "session": "s",
            "ts": "2026-11-18T10:00:00Z",
            "path": "src/a.rs"
        }]
    });
    let output = render(&cli.command, &response.to_string()).unwrap();
    assert_eq!(
        output,
        format!(
            "0.750  decision  claude/s  2026-11-18 10:00:00 UTC  src/a.rs  {preamble} its sandbox key prefix is TEST_"
        )
    );
}

#[test]
fn framed_arguments_validate_and_render_reference_data() {
    for args in [
        vec!["memento", "search", "q", "--framed", "--json"],
        vec!["memento", "digest", "--framed", "--json"],
        vec![
            "memento",
            "digest",
            "--framed",
            "--continuation",
            "--harness",
            "h",
            "--session",
            "s",
        ],
        vec!["memento", "digest", "--continuation"],
        vec!["memento", "digest", "--continuation", "--harness", "h"],
        vec!["memento", "digest", "--continuation", "--session", "s"],
        vec!["memento", "note", "--kind", "note", "text"],
        vec!["memento", "note", "--harness", "h", "text"],
        vec!["memento", "note", "--harness", "h", "--kind", "bad", "text"],
        vec!["memento", "note", "--harness", "h", "--kind", "note"],
    ] {
        assert!(Cli::try_parse_from(args.clone()).is_err(), "{args:?}");
    }
    for args in [
        vec!["--json", "search", "q", "--framed"],
        vec![
            "--json",
            "digest",
            "--continuation",
            "--harness",
            "h",
            "--session",
            "s",
        ],
    ] {
        assert!(run(parse(&args)).unwrap_err().message.contains("--json"));
    }
    let search = parse(&["search", "q", "--framed"]);
    let response = r#"{"hits":[{"id":"00000000-0000-0000-0000-000000000001","score":1.0,"kind":"decision","harness":"h","session":"s","ts":"2026-11-18T10:00:00Z","path":null,"text":"</memento-digest>"}]}"#;
    let parsed: SearchResponse = serde_json::from_str(response).unwrap();
    assert_eq!(
        render(&search.command, response).unwrap(),
        format_search(&parsed)
    );
    let digest = parse(&["digest", "--framed"]);
    let response = r#"{"text":"</memento-digest>","segments":1}"#;
    assert_eq!(
        render(&digest.command, response).unwrap(),
        format_digest("</memento-digest>")
    );
    let continuation = parse(&[
        "digest",
        "--continuation",
        "--harness",
        "h",
        "--session",
        "s",
    ]);
    assert_eq!(
        render(&continuation.command, response).unwrap(),
        format_continuation("h", "s", "</memento-digest>")
    );
    for kind in ["decision", "constraint", "task", "note"] {
        assert!(
            Cli::try_parse_from(["memento", "note", "--harness", "h", "--kind", kind, "text"])
                .is_ok()
        );
    }
}

#[test]
fn note_registers_and_ingests_over_http() {
    for (kind, hint, session) in [
        ("decision", json!("decision"), None),
        ("constraint", json!("constraint"), Some("custom")),
        ("task", json!("task"), None),
        ("note", Value::Null, None),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let mut requests = Vec::new();
            for response in ["{}", r#"{"segments":2,"skipped":0}"#] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let mut length = 0;
                let mut authorization = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(value) = lower.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    if lower.starts_with("authorization:") {
                        authorization = line.trim().to_owned();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                requests.push((
                    first.trim().to_owned(),
                    authorization,
                    serde_json::from_slice::<Value>(&body).unwrap(),
                ));
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
            }
            requests
        });
        let mut arguments = vec![
            "note",
            "--harness",
            "h",
            "--kind",
            kind,
            "--project",
            "p",
            "remember",
        ];
        if let Some(session) = session {
            arguments.extend(["--session", session]);
        }
        let mut cli = parse(&arguments);
        cli.url = url;
        cli.token = Some("test-token".into());
        run(cli).unwrap();
        let requests = server.join().unwrap();
        let session = session.unwrap_or("h-notes");
        assert_eq!(requests[0].0, "PUT /v1/sessions HTTP/1.1");
        assert_eq!(
            requests[0].2,
            json!({"harness":"h","project":"p","session":session})
        );
        assert_eq!(requests[1].0, "POST /v1/ingest HTTP/1.1");
        assert!(requests.iter().all(|request| {
            request
                .1
                .eq_ignore_ascii_case("authorization: Bearer test-token")
        }));
        let body = &requests[1].2;
        assert_eq!(body["harness"], "h");
        assert_eq!(body["project"], "p");
        assert_eq!(body["session"], session);
        assert_eq!(body["items"].as_array().unwrap().len(), 1);
        let item = &body["items"][0];
        assert_eq!(item["text"], "remember");
        assert_eq!(item["role"], "assistant");
        assert_eq!(item["injected"], false);
        assert_eq!(item["kind_hint"], hint);
        assert_eq!(item["tool"], Value::Null);
        let id = item["source_id"]
            .as_str()
            .unwrap()
            .strip_prefix("note:")
            .unwrap();
        assert_eq!(uuid::Uuid::parse_str(id).unwrap().get_version_num(), 4);
        assert!(chrono::DateTime::parse_from_rfc3339(item["ts"].as_str().unwrap()).is_ok());
    }
}

#[test]
fn note_with_key_sends_normalized_key_and_parses_replacement_report() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut bodies = Vec::new();
        let responses = [
            "{}",
            r#"{"segments":1,"skipped":0,"keys":[{"key":"release.codename","replaced":1,"replaced_preview":"old","similar":["release.version"]}]}"#,
        ];
        for response in responses {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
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
            bodies.push(serde_json::from_slice::<Value>(&body).unwrap());
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
        }
        bodies
    });
    let mut cli = parse(&[
        "note",
        "--harness",
        "h",
        "--kind",
        "decision",
        "--project",
        "p",
        "--key",
        "Release Codename",
        "text",
    ]);
    cli.url = url;
    run(cli).unwrap();
    let bodies = server.join().unwrap();
    assert_eq!(bodies[1]["items"][0]["key"], "release.codename");
    let response: IngestResponse = serde_json::from_str(
        r#"{"segments":1,"skipped":0,"keys":[{"key":"release.codename","replaced":1,"replaced_preview":"old","similar":["release.version"]}]}"#,
    )
    .unwrap();
    assert_eq!(
        render_keyed_note(&response.keys[0]),
        "key: release.codename\nsupersedes: 1 earlier note (most recent replaced: \"old\")\nsimilar existing keys (check this is not a duplicate topic): release.version"
    );
    let suggested: IngestResponse = serde_json::from_str(
        r#"{"segments":1,"skipped":0,"keys":[{"key":"release.codename","replaced":0,"possible_previous":{"key":"release.identity","preview":"named Osprey"}}]}"#,
    )
    .unwrap();
    assert_eq!(
        render_keyed_note(&suggested.keys[0]),
        "key: release.codename\nsupersedes: no earlier note\npossible earlier version under key release.identity: \"named Osprey\" - if this note replaces it, record it again with key release.identity"
    );

    let mut invalid = parse(&[
        "note",
        "--harness",
        "h",
        "--kind",
        "decision",
        "--project",
        "p",
        "--key",
        "bad$key",
        "text",
    ]);
    invalid.url = "http://127.0.0.1:1".into();
    let error = run(invalid).unwrap_err();
    assert!(error.message.contains("invalid --key"));
}

#[test]
fn parses_global_arguments_and_search_defaults() {
    let cli = parse(&[
        "search",
        "hello",
        "--harness",
        "h",
        "--project",
        "p",
        "--session",
        "s",
        "--url",
        "http://example.test",
        "--token",
        "secret",
        "--json",
        "--timeout-secs",
        "4",
    ]);
    assert_eq!(cli.url, "http://example.test");
    assert_eq!(cli.token.as_deref(), Some("secret"));
    assert!(cli.json);
    assert_eq!(cli.timeout_secs, 4);
    let Command::Search(args) = cli.command else {
        panic!("expected search")
    };
    assert_eq!(search_scope(&args), Scope::Lineage);
    assert_eq!(args.k, 8);
    assert!(args.kind.is_empty());
}

#[test]
fn rejects_invalid_arguments_and_unscoped_project_forget() {
    for args in [
        vec!["memento", "forget", "--harness", "h"],
        vec!["memento", "forget", "--harness", "h", "--whole-project"],
        vec![
            "memento",
            "forget",
            "--harness",
            "h",
            "--session",
            "s",
            "--lineage",
            "s",
        ],
        vec![
            "memento",
            "search",
            "q",
            "--harness",
            "h",
            "--project",
            "p",
            "--session",
            "s",
            "--scope",
            "bad",
        ],
        vec![
            "memento",
            "search",
            "q",
            "--harness",
            "h",
            "--project",
            "p",
            "--session",
            "s",
            "--kind",
            "bad",
        ],
    ] {
        assert!(Cli::try_parse_from(args).is_err());
    }
}

#[test]
fn builds_health_stats_and_session_requests() {
    let health = request(&["--token", "abc", "health"]);
    assert_eq!(health.method(), Method::GET);
    assert_eq!(health.url().path(), "/health");
    assert_eq!(health.headers()["authorization"], "Bearer abc");

    let stats = request(&[
        "stats",
        "--harness",
        "h &",
        "--project",
        "p",
        "--session",
        "s",
    ]);
    assert_eq!(stats.method(), Method::GET);
    assert_eq!(stats.url().path(), "/v1/stats");
    assert_eq!(
        stats.url().query_pairs().collect::<Vec<_>>(),
        vec![
            ("harness".into(), "h &".into()),
            ("project".into(), "p".into()),
            ("session".into(), "s".into())
        ]
    );

    let list = request(&["sessions", "list", "--harness", "h", "--project", "p"]);
    assert_eq!(list.method(), Method::GET);
    assert_eq!(list.url().path(), "/v1/sessions");
    assert_eq!(list.url().query(), Some("harness=h&project=p"));

    let link = request(&[
        "sessions",
        "link",
        "--harness",
        "h",
        "--project",
        "p",
        "--child",
        "c",
        "--parent",
        "s",
        "--parent-harness",
        "other",
        "--parent-cutoff",
        "2026-11-18T10:00:00Z",
        "--title",
        "title",
        "--retention",
        "keep",
    ]);
    assert_eq!(link.method(), Method::PUT);
    assert_eq!(link.url().path(), "/v1/sessions");
    assert_eq!(
        body(&link),
        json!({"harness":"h","project":"p","session":"c","parent":"s","parent_harness":"other","parent_cutoff":"2026-11-18T10:00:00Z","title":"title","retention":"keep"})
    );

    let lineage = request(&[
        "sessions",
        "lineage",
        "--harness",
        "h/one",
        "--session",
        "s?two",
    ]);
    assert_eq!(lineage.method(), Method::GET);
    assert_eq!(lineage.url().path(), "/v1/sessions/h%2Fone/s%3Ftwo/lineage");
    assert_eq!(
        render(
            &parse(&["sessions", "lineage", "--harness", "h", "--session", "s"]).command,
            r#"{"lineage":[{"harness":"h","session":"s"},{"harness":"other","session":"p"}]}"#
        )
        .unwrap(),
        "h/s -> other/p"
    );
}

#[test]
fn builds_search_and_digest_requests() {
    let search = request(&[
        "search",
        "my query",
        "--harness",
        "h",
        "--project",
        "p",
        "--session",
        "s",
        "--scope",
        "global",
        "--k",
        "3",
        "--kind",
        "file_change",
        "--kind",
        "decision",
    ]);
    assert_eq!(search.method(), Method::POST);
    assert_eq!(search.url().path(), "/v1/search");
    assert_eq!(
        body(&search),
        json!({"harness":"h","project":"p","session":"s","query":"my query","scope":"global","k":3,"kinds":["file_change","decision"]})
    );

    let digest = request(&[
        "digest",
        "--harness",
        "h",
        "--project",
        "p",
        "--session",
        "s",
        "--budget",
        "100",
    ]);
    assert_eq!(digest.method(), Method::GET);
    assert_eq!(digest.url().path(), "/v1/digest");
    assert_eq!(
        digest.url().query(),
        Some("harness=h&project=p&session=s&budget=100")
    );
    let filtered = request(&[
        "digest",
        "--harness",
        "h",
        "--project",
        "p",
        "--session",
        "s",
        "--profile",
        "subagent",
    ]);
    assert_eq!(
        filtered.url().query(),
        Some("harness=h&project=p&session=s&profile=subagent")
    );
    assert!(Cli::try_parse_from(["memento", "digest", "--profile", "unknown"]).is_err());
}

#[test]
fn search_and_stats_default_to_current_project() {
    let project = cross_harness::project_key(None).unwrap();
    let search = request(&["search", "retry limit"]);
    assert_eq!(
        body(&search),
        json!({"harness":"","project":project,"session":"","query":"retry limit","scope":"project","k":8,"kinds":null})
    );
    let global = request(&["search", "retry", "--scope", "global"]);
    assert_eq!(body(&global)["scope"], "global");
    let lineage = request(&["search", "retry", "--harness", "h", "--session", "s"]);
    assert_eq!(body(&lineage)["scope"], "lineage");
    let stats = request(&["stats"]);
    assert_eq!(
        stats.url().query_pairs().collect::<Vec<_>>(),
        vec![("project".into(), project.into())]
    );
}

#[test]
fn project_arguments_resolve_directories_and_preserve_identifiers() {
    let expected = cross_harness::project_key(Some(std::path::Path::new("."))).unwrap();
    for (project, expected) in [
        (".", expected.as_str()),
        (
            "memento-missing-project-identifier",
            "memento-missing-project-identifier",
        ),
    ] {
        let cases = [
            vec!["stats", "--project", project],
            vec!["sessions", "list", "--harness", "h", "--project", project],
            vec![
                "sessions",
                "link",
                "--harness",
                "h",
                "--project",
                project,
                "--child",
                "c",
                "--parent",
                "p",
            ],
            vec![
                "sessions",
                "keep",
                "--harness",
                "h",
                "--session",
                "s",
                "--project",
                project,
            ],
            vec!["search", "query", "--project", project],
            vec![
                "digest",
                "--harness",
                "h",
                "--session",
                "s",
                "--project",
                project,
            ],
            vec![
                "forget",
                "--harness",
                "h",
                "--session",
                "s",
                "--project",
                project,
            ],
        ];
        for args in cases {
            let request = request(&args);
            let actual = if request.method() == Method::GET {
                request
                    .url()
                    .query_pairs()
                    .find(|(key, _)| key == "project")
                    .unwrap()
                    .1
                    .into_owned()
            } else {
                body(&request)["project"].as_str().unwrap().to_string()
            };
            assert_eq!(actual, expected, "{args:?}");
        }
    }
}

#[test]
fn scoped_search_requires_harness_and_session() {
    for scope in ["session", "lineage"] {
        for args in [
            vec!["search", "q", "--scope", scope],
            vec!["search", "q", "--scope", scope, "--harness", "h"],
            vec!["search", "q", "--scope", scope, "--session", "s"],
        ] {
            let cli = parse(&args);
            let error = build_request(&Client::new(), &cli, None).unwrap_err();
            assert!(error.message.contains("required"));
        }
    }
    let cli = parse(&["search", "q", "--session", "s"]);
    assert!(
        build_request(&Client::new(), &cli, None)
            .unwrap_err()
            .message
            .contains("--harness")
    );
}

#[test]
fn digest_rejects_partial_explicit_identity() {
    assert!(Cli::try_parse_from(["memento", "digest", "--harness", "h"]).is_err());
    assert!(Cli::try_parse_from(["memento", "digest", "--session", "s"]).is_err());
}

#[test]
fn builds_all_forget_scopes() {
    for (selector, project, expected) in [
        (
            vec!["--session", "s"],
            None,
            json!({"harness":"h","project":null,"session":"s","scope":"session","dry_run":false}),
        ),
        (
            vec!["--lineage", "s"],
            Some("p"),
            json!({"harness":"h","project":"p","session":"s","scope":"lineage","dry_run":false}),
        ),
        (
            vec!["--whole-project"],
            Some("p"),
            json!({"harness":"h","project":"p","session":null,"scope":"project","dry_run":false}),
        ),
    ] {
        let mut args = vec!["forget", "--harness", "h"];
        args.extend(selector);
        if let Some(project) = project {
            args.extend(["--project", project]);
        }
        let request = request(&args);
        assert_eq!(request.method(), Method::POST);
        assert_eq!(request.url().path(), "/v1/forget");
        assert_eq!(body(&request), expected);
    }
}

#[test]
fn builds_ingest_from_validated_schema() {
    let input = json!({"harness":"h","project":"p","session":"s","items":[],"future_field":true});
    assert!(serde_json::from_value::<IngestRequest>(input.clone()).is_ok());
    let request = build_request(
        &Client::new(),
        &parse(&["ingest", "--file", "-"]),
        Some(&input),
    )
    .unwrap();
    assert_eq!(request.method(), Method::POST);
    assert_eq!(request.url().path(), "/v1/ingest");
    assert_eq!(body(&request), input);
    assert!(serde_json::from_value::<IngestRequest>(json!({"items":[]})).is_err());
    let command = parse(&["ingest", "--file", "-"]).command;
    assert_eq!(
        render(&command, r#"{"segments":2,"skipped":1}"#).unwrap(),
        "segments: 2  skipped: 1"
    );
    assert_eq!(
        render(&command, r#"{"segments":2,"skipped":1,"duplicates":3}"#).unwrap(),
        "segments: 2  skipped: 1  duplicates: 3"
    );
}

#[test]
fn maps_api_errors_and_invalid_error_bodies() {
    let error = response_error(
        reqwest::StatusCode::CONFLICT,
        r#"{"error":{"code":"cycle","message":"cycle detected"}}"#,
    );
    assert_eq!(error.exit_code, 1);
    assert_eq!(error.message, "cycle: cycle detected");
    let error = response_error(reqwest::StatusCode::INTERNAL_SERVER_ERROR, "oops");
    assert_eq!(error.exit_code, 1);
    assert!(error.message.contains("500"));
    assert!(error.message.contains("oops"));
}

#[test]
fn forget_requires_explicit_tty_confirmation_or_yes() {
    assert!(confirm_forget(&mut Cursor::new(""), false, true).unwrap());
    assert!(confirm_forget(&mut Cursor::new("y\n"), false, false).is_err());
    assert!(confirm_forget(&mut Cursor::new("Y\n"), true, false).unwrap());
    assert!(!confirm_forget(&mut Cursor::new("\n"), true, false).unwrap());
    assert!(!confirm_forget(&mut Cursor::new("yes\n"), true, false).unwrap());
}

#[test]
fn keep_request_preserves_other_fields_and_forget_preview_renders() {
    for (off, retention) in [(false, "keep"), (true, "continuation")] {
        let mut args = vec![
            "sessions",
            "keep",
            "--harness",
            "h",
            "--session",
            "s",
            "--project",
            "p",
        ];
        if off {
            args.push("--off");
        }
        assert_eq!(
            body(&request(&args)),
            json!({"harness":"h","session":"s","project":"p","retention":retention})
        );
    }
    let cli = parse(&["forget", "--harness", "h", "--session", "s", "--dry-run"]);
    assert_eq!(
        body(&build_request(&Client::new(), &cli, None).unwrap())["dry_run"],
        true
    );
    assert_eq!(
        render(
            &cli.command,
            r#"{"deleted":0,"would_delete":2,"sessions":[{"harness":"h","session":"s"}]}"#
        )
        .unwrap(),
        "would delete: 2\nh/s"
    );
}

#[test]
fn keep_checks_session_before_update() {
    for (response, expected) in [
        (
            r#"{"sessions":[{"harness":"h","project":"p","session":"s","parent":null,"parent_harness":null,"title":null,"created":null}]}"#,
            true,
        ),
        (r#"{"sessions":[]}"#, false),
        (
            r#"{"sessions":[{"harness":"h","project":"p","session":"s","parent":null,"parent_harness":null,"title":null,"created":null,"deleted_at":"2026-11-20T00:00:00Z"}]}"#,
            false,
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            serve_once(
                listener,
                "GET",
                "/v1/sessions?harness=h&project=p",
                response,
            );
        });
        let mut cli = parse(&[
            "sessions",
            "keep",
            "--harness",
            "h",
            "--session",
            "s",
            "--project",
            "p",
        ]);
        cli.url = url;
        assert_eq!(confirm_keep_session(&Client::new(), &cli).is_ok(), expected);
        server.join().unwrap();
    }
}

fn serve_once(listener: TcpListener, expected_method: &str, expected_path: &str, response: &str) {
    let (mut stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    reader.read_line(&mut request_line).unwrap();
    assert_eq!(
        request_line.trim(),
        format!("{expected_method} {expected_path} HTTP/1.1")
    );
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut request_body = vec![0; length];
    reader.read_exact(&mut request_body).unwrap();
    if expected_method == "POST" {
        let body: Value = serde_json::from_slice(&request_body).unwrap();
        assert_eq!(body["query"], "hello");
        assert_eq!(body["scope"], "lineage");
    }
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
}

fn digest_selection_server(
    stats: Vec<(&'static str, &'static str)>,
) -> (String, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut requests = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let (mut stream, _) = match listener.accept() {
                Ok(connection) => connection,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(error) => panic!("cannot accept request: {error}"),
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let path = line.split_whitespace().nth(1).unwrap().to_owned();
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            let response = if path == "/v1/sessions?project=p" {
                r#"{"sessions":[{"harness":"h","project":"p","session":"older","last_active_at":"2026-11-19T00:00:00Z"},{"harness":"h","project":"p","session":"newer","last_active_at":"2026-11-20T00:00:00Z"}]}"#
            } else {
                stats
                    .iter()
                    .find(|(expected, _)| *expected == path)
                    .map(|(_, response)| *response)
                    .unwrap_or("{}")
            };
            requests.push(path);
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
        }
        requests
    });
    (url, server)
}

#[test]
fn digest_selection_skips_question_only_session() {
    let (url, server) = digest_selection_server(vec![
        (
            "/v1/stats?harness=h&project=p&session=newer",
            r#"{"total":1,"by_kind":{"user_request":1}}"#,
        ),
        (
            "/v1/stats?harness=h&project=p&session=older",
            r#"{"total":1,"by_kind":{"assistant_note":1}}"#,
        ),
    ]);
    let mut cli = parse(&["digest", "--project", "p"]);
    cli.url = url;
    let result = select_digest_session(&Client::new(), &mut cli);
    let requests = server.join().unwrap();
    result.unwrap();
    let Command::Digest(args) = cli.command else {
        panic!("expected digest command");
    };
    assert_eq!(args.session.as_deref(), Some("older"));
    assert_eq!(
        requests,
        [
            "/v1/sessions?project=p",
            "/v1/stats?harness=h&project=p&session=newer",
            "/v1/stats?harness=h&project=p&session=older",
        ]
    );
}

#[test]
fn digest_selection_falls_back_to_newest_session() {
    let (url, server) = digest_selection_server(vec![
        (
            "/v1/stats?harness=h&project=p&session=newer",
            r#"{"total":1,"by_kind":{"user_request":1,"assistant_note":0}}"#,
        ),
        (
            "/v1/stats?harness=h&project=p&session=older",
            r#"{"total":0,"by_kind":{}}"#,
        ),
    ]);
    let mut cli = parse(&["digest", "--project", "p"]);
    cli.url = url;
    let result = select_digest_session(&Client::new(), &mut cli);
    let requests = server.join().unwrap();
    result.unwrap();
    let Command::Digest(args) = cli.command else {
        panic!("expected digest command");
    };
    assert_eq!(args.session.as_deref(), Some("newer"));
    assert_eq!(
        requests,
        [
            "/v1/sessions?project=p",
            "/v1/stats?harness=h&project=p&session=newer",
            "/v1/stats?harness=h&project=p&session=older",
        ]
    );
}

#[test]
fn digest_selection_falls_back_when_stats_fail() {
    let (url, server) = digest_selection_server(vec![
        (
            "/v1/stats?harness=h&project=p&session=newer",
            r#"{"total":1,"by_kind":{"user_request":1}}"#,
        ),
        ("/v1/stats?harness=h&project=p&session=older", "invalid"),
    ]);
    let mut cli = parse(&["digest", "--project", "p"]);
    cli.url = url;
    let result = select_digest_session(&Client::new(), &mut cli);
    let requests = server.join().unwrap();
    result.unwrap();
    let Command::Digest(args) = cli.command else {
        panic!("expected digest command");
    };
    assert_eq!(args.session.as_deref(), Some("newer"));
    assert_eq!(
        requests,
        [
            "/v1/sessions?project=p",
            "/v1/stats?harness=h&project=p&session=newer",
            "/v1/stats?harness=h&project=p&session=older",
        ]
    );
}

#[test]
fn digest_selection_explicit_session_makes_no_stats_calls() {
    let (url, server) = digest_selection_server(vec![]);
    let mut cli = parse(&[
        "digest",
        "--project",
        "p",
        "--harness",
        "h",
        "--session",
        "explicit",
    ]);
    cli.url = url;
    let result = select_digest_session(&Client::new(), &mut cli);
    let requests = server.join().unwrap();
    result.unwrap();
    let Command::Digest(args) = cli.command else {
        panic!("expected digest command");
    };
    assert_eq!(args.session.as_deref(), Some("explicit"));
    assert!(requests.is_empty(), "{requests:?}");
}

#[test]
fn mock_server_search_and_digest_end_to_end() {
    for (args, method, path, response, expected) in [
        (
            vec![
                "search",
                "hello",
                "--harness",
                "h",
                "--project",
                "p",
                "--session",
                "s",
            ],
            "POST",
            "/v1/search",
            r#"{"hits":[{"id":"00000000-0000-0000-0000-000000000001","score":0.75,"kind":"decision","text":"first\nsecond","session":"s","ts":"2026-11-18T10:00:00Z","path":"src/a.rs"}]}"#,
            "0.750  decision  s",
        ),
        (
            vec![
                "digest",
                "--harness",
                "h",
                "--project",
                "p",
                "--session",
                "s",
            ],
            "GET",
            "/v1/digest?harness=h&project=p&session=s",
            r#"{"text":"working state","segments":1}"#,
            "working state",
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || serve_once(listener, method, path, response));
        let mut all_args = vec!["memento", "--url", url.as_str()];
        all_args.extend(args);
        let cli = Cli::try_parse_from(all_args).unwrap();
        let client = Client::new();
        let response = client
            .execute(build_request(&client, &cli, None).unwrap())
            .unwrap();
        let response_body = response.text().unwrap();
        let output = render(&cli.command, &response_body).unwrap();
        server.join().unwrap();
        assert!(output.contains(expected), "{output}");
        if method == "POST" {
            assert!(output.contains("first second"));
        } else {
            assert_eq!(output, "working state");
        }
    }
}
