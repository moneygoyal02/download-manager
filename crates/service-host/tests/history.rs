//! A long history through the front door: what a window of a list costs the client that the
//! desktop shell uses, with a hundred thousand downloads on record (docs/phase-5a-plan.md,
//! section 9, the engine's side of S12).
//!
//! A measurement, run by hand, on a database that a test of `storage` leaves for it
//! (`list_tests::a_long_history_at_rest_is_opened_cut_and_copied`); the script
//! `scripts\engine-measure-service.ps1` runs the two one after the other and then asks the same
//! lists of `dlm-engine serve`, through its pipe.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::time::Instant;

use ipc_protocol::{ListResult, RequestEnvelope, method};
use platform_services::{AppIdentity, paths};
use serde_json::{Value, json};
use service_host::{EngineClient, HostConfig, InProcessClient, ServiceHost};

/// Names the database the lists are read from, by the name the test of `storage` leaves it under.
const HISTORY_KEPT_AS: &str = "DLM_TESTS_HISTORY_KEPT_AS";
/// How often a list is asked for to be timed.
const READINGS: usize = 5;
/// The groups of states a list is asked for, as the test of `storage` asks for them. No state
/// named: every state.
const GROUPS: [(&str, &[&str]); 6] = [
    ("every state", &[]),
    ("completed", &["completed"]),
    (
        "at work",
        &[
            "connecting",
            "downloading",
            "waiting_retry",
            "verifying",
            "processing",
        ],
    ),
    ("failed or waiting for the user", &["failed", "needs_attention"]),
    ("paused", &["paused"]),
    (
        "not completed",
        &[
            "queued",
            "connecting",
            "downloading",
            "waiting_retry",
            "needs_attention",
            "paused",
            "stopped",
            "verifying",
            "processing",
            "failed",
        ],
    ),
];

/// Drives client futures on a small runtime of the test's own, separate from the engine's.
fn run<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(future)
}

/// What asking for one list several times came to.
struct Timed {
    /// From the request to the answer, in milliseconds: the middle one of the readings.
    middle: f64,
    longest: f64,
    /// The same with the answer written as the text that is handed to the window.
    as_text: f64,
    /// How long that text is.
    bytes: usize,
    matching: u64,
    rows: usize,
}

/// The parameters of a list of `group`, with what `more` says of it.
fn list_of(group: &[&str], mut more: Value) -> Value {
    if !group.is_empty() {
        more["states"] = json!(group);
    }
    more
}

async fn timed(client: &InProcessClient, number: &mut u64, params: &Value) -> Timed {
    let mut to_the_answer = Vec::with_capacity(READINGS);
    let mut to_the_text = Vec::with_capacity(READINGS);
    let mut last = None;
    for _ in 0..READINGS {
        *number += 1;
        let request = RequestEnvelope::new(*number, method::DOWNLOADS_LIST, params.clone());
        let started = Instant::now();
        let response = client.request(request).await;
        to_the_answer.push(started.elapsed().as_secs_f64() * 1_000.0);
        let text = serde_json::to_string(&response).unwrap();
        to_the_text.push(started.elapsed().as_secs_f64() * 1_000.0);
        assert!(response.ok, "{response:?}");
        let result: ListResult = serde_json::from_value(response.result.unwrap()).unwrap();
        last = Some((text.len(), result));
    }
    to_the_answer.sort_by(f64::total_cmp);
    to_the_text.sort_by(f64::total_cmp);
    let (bytes, result) = last.unwrap();
    Timed {
        middle: to_the_answer[READINGS / 2],
        longest: to_the_answer[READINGS - 1],
        as_text: to_the_text[READINGS / 2],
        bytes,
        matching: result.matching,
        rows: result.rows.len(),
    }
}

#[test]
#[ignore = "times the lists of a long history that a test of `storage` has left, named in DLM_TESTS_HISTORY_KEPT_AS; run it alone, with --release"]
fn the_lists_of_a_long_history_through_the_client_of_the_desktop_program() {
    let kept = std::env::var_os(HISTORY_KEPT_AS)
        .map(PathBuf::from)
        .expect("DLM_TESTS_HISTORY_KEPT_AS names the database that the test of `storage` left");
    let folder = test_support::scratch_dir();
    let identity = AppIdentity::new("test.app").unwrap();
    let folders = paths::layout_xdg(
        &folder.path().join("data"),
        &folder.path().join("state"),
        &folder.path().join("cache"),
        &identity,
    );
    folders.create_all().unwrap();
    std::fs::copy(&kept, folders.database_file()).unwrap();

    // The host as the desktop program starts it, but for the folders that a cloud client
    // synchronises on this machine, which are none of the test's business.
    let mut config = HostConfig::new(folders);
    config.cloud_sync_roots.clear();
    let started = Instant::now();
    let host = ServiceHost::start(config).unwrap();
    let client = host.connect();
    let mut number = 1;
    run(async {
        let hello = json!({ "protocols": [1], "client": { "role": "ui", "name": "test", "version": "0" } });
        let shaken = client
            .request(RequestEnvelope::new(number, method::ENGINE_HELLO, hello))
            .await;
        assert!(shaken.ok, "{shaken:?}");
        // The first list is served when the start has sorted the records and cut the history.
        let all = timed(&client, &mut number, &json!({ "length": 0 })).await;
        println!(
            "--- {}: the host was started and had answered a first list after {:.0} ms",
            all.matching,
            started.elapsed().as_secs_f64() * 1_000.0
        );
        let label = format!("{} in the process", all.matching);

        println!(
            "--- {label}: sort, order, states, where, in front, matching, rows, middle ms, longest ms, middle ms \
             with the answer as text, bytes of that text"
        );
        let mut slowest: f64 = 0.0;
        for sort in ["added", "name", "size", "state", "completed"] {
            for order in ["ascending", "descending"] {
                for (group, states) in GROUPS {
                    let matching = timed(&client, &mut number, &list_of(states, json!({ "length": 0 })))
                        .await
                        .matching;
                    let positions = [
                        ("start", 0),
                        ("middle", (matching / 2).saturating_sub(250)),
                        ("end", matching.saturating_sub(500)),
                    ];
                    for (position, offset) in positions {
                        let asked = json!({ "sort": sort, "order": order, "offset": offset, "length": 500 });
                        let list = timed(&client, &mut number, &list_of(states, asked)).await;
                        assert_eq!(list.matching, matching);
                        assert_eq!(list.rows as u64, (matching - offset).min(500));
                        slowest = slowest.max(list.as_text);
                        println!(
                            "{label},{sort},{order},{group},{position},{offset},{matching},{},{:.2},{:.2},{:.2},{}",
                            list.rows, list.middle, list.longest, list.as_text, list.bytes
                        );
                    }
                }
            }
        }
        println!(
            "--- {label}: the slowest of these lists took {slowest:.2} ms to its text (the middle one of \
             {READINGS} readings)"
        );

        println!(
            "--- {label}: text, states, sort, matching, rows, middle ms, longest ms, middle ms with the answer as \
             text, bytes of that text"
        );
        for (name, text) in [
            ("holiday-12", "holiday-12"),
            ("example.org", "example.org"),
            ("HTTPS://", "HTTPS://"),
            ("no download has this", "no download has this"),
            ("\\u00fcBUNG-4", "\u{fc}BUNG-4"),
        ] {
            for (group, states) in GROUPS {
                for sort in ["added", "name"] {
                    let asked = json!({ "text": text, "sort": sort, "order": "descending", "offset": 0, "length": 500 });
                    let list = timed(&client, &mut number, &list_of(states, asked)).await;
                    println!(
                        "{label},{name},{group},{sort},{},{},{:.2},{:.2},{:.2},{}",
                        list.matching, list.rows, list.middle, list.longest, list.as_text, list.bytes
                    );
                }
            }
        }
    });
    drop(client);
    host.shutdown();
}
