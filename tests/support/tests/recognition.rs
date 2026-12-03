//! The test server as a server that is asked again, tried with a plain socket client.
//!
//! The engine's tests for pause, resume and recovery rest on four more abilities of the server: a
//! file is described by the validators its test chose; a part on condition is given for this
//! file as it is and for nothing else; a test can change the file between two requests; and the
//! server keeps an account of what it sent, however often it sent it. Each is shown here without
//! the engine, so that a failure of an engine test is the engine's.

// Test helpers outside `#[test]` functions may unwrap: a failure there should fail the test.
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use test_support::sockets::RawClient;
use test_support::{Content, FileResource, Reply, TestServer};

const KIB: u64 = 1024;

fn get(target: &str, extra: &str) -> Vec<u8> {
    format!("GET {target} HTTP/1.1\r\nHost: test\r\n{extra}\r\n").into_bytes()
}

/// The value of a header in a response head, if the head has it.
fn header<'head>(head: &'head str, name: &str) -> Option<&'head str> {
    head.lines().skip(1).find_map(|line| {
        let (candidate, value) = line.split_once(':')?;
        candidate.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

/// Sends one request on `client` and returns the head of the answer and its body.
fn exchange(client: &mut RawClient, extra: &str) -> (String, Vec<u8>) {
    client.send(&get("/file.bin", extra)).unwrap();
    let head = client.read_head().unwrap();
    let length: usize = header(&head, "content-length").unwrap().parse().unwrap();
    let body = client.read_exact(length).unwrap();
    (head, body)
}

#[test]
fn a_file_is_described_by_the_validators_its_test_chose() {
    let content = Content::new(11, 8 * KIB);
    let described: [(&str, FileResource, bool, bool); 4] = [
        ("strong", FileResource::new(content), true, true),
        ("weak", FileResource::new(content).with_weak_tag(), true, true),
        ("date", FileResource::new(content).with_date_only(), false, true),
        (
            "none",
            FileResource::new(content).without_validators(),
            false,
            false,
        ),
    ];
    for (name, file, has_tag, has_date) in described {
        let server = TestServer::start(move |request| file.respond(request));
        let mut client = RawClient::connect(server.address()).unwrap();
        let (head, body) = exchange(&mut client, "Range: bytes=0-99\r\n");

        assert!(head.starts_with("HTTP/1.1 206 "), "{name}: {head}");
        assert!(
            body == content.bytes(0..100),
            "{name}: the body is not the content"
        );
        assert_eq!(header(&head, "etag").is_some(), has_tag, "{name}: {head}");
        assert_eq!(
            header(&head, "last-modified").is_some(),
            has_date,
            "{name}: {head}"
        );
        match name {
            // A strong tag is a quoted string; a weak one says so in front of it.
            "strong" => assert!(header(&head, "etag").unwrap().starts_with('"'), "{head}"),
            "weak" => assert!(header(&head, "etag").unwrap().starts_with("W/\""), "{head}"),
            _ => {}
        }
        server.assert_downloads_only();
    }
}

#[test]
fn a_part_on_condition_is_given_for_this_file_as_it_is_and_for_nothing_else() {
    let content = Content::new(12, 8 * KIB);
    let file = FileResource::new(content);
    let tag = file.etag.clone().unwrap();
    let date = file.last_modified.clone().unwrap();
    let server = TestServer::start(move |request| file.respond(request));
    let mut client = RawClient::connect(server.address()).unwrap();

    let part = |condition: &str| format!("Range: bytes=100-199\r\nIf-Range: {condition}\r\n");

    // This file's strong tag, and this file's date: the part.
    for condition in [tag.as_str(), date.as_str()] {
        let (head, body) = exchange(&mut client, &part(condition));
        assert!(head.starts_with("HTTP/1.1 206 "), "{condition}: {head}");
        assert_eq!(
            header(&head, "content-range"),
            Some("bytes 100-199/8192"),
            "{head}"
        );
        assert!(body == content.bytes(100..200), "{condition}");
    }

    // Another tag, another date, and this file's tag made weak: the whole file.
    let weakened = format!("W/{tag}");
    for condition in ["\"another\"", "Mon, 30 Nov 2026 10:00:00 GMT", weakened.as_str()] {
        let (head, body) = exchange(&mut client, &part(condition));
        assert!(head.starts_with("HTTP/1.1 200 "), "{condition}: {head}");
        assert!(header(&head, "content-range").is_none(), "{condition}: {head}");
        assert!(body == content.to_vec(), "{condition}");
    }
    server.assert_downloads_only();
}

#[test]
fn a_weak_tag_is_never_a_condition_also_for_a_file_that_has_only_that() {
    let content = Content::new(13, 4 * KIB);
    let file = FileResource::new(content).with_weak_tag();
    let tag = file.etag.clone().unwrap();
    let server = TestServer::start(move |request| file.respond(request));
    let mut client = RawClient::connect(server.address()).unwrap();

    let (head, body) = exchange(&mut client, &format!("Range: bytes=0-9\r\nIf-Range: {tag}\r\n"));
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert_eq!(body.len() as u64, content.len());
    server.assert_downloads_only();
}

#[test]
fn a_test_can_change_the_file_between_two_requests() {
    let before = Content::new(14, 4 * KIB);
    let after = before.replaced_by(15);
    let file = Arc::new(Mutex::new(FileResource::new(before)));
    let server = TestServer::start({
        let file = Arc::clone(&file);
        move |request| file.lock().unwrap().respond(request)
    });
    let mut client = RawClient::connect(server.address()).unwrap();

    let (head, body) = exchange(&mut client, "Range: bytes=0-999\r\n");
    assert!(head.starts_with("HTTP/1.1 206 "), "{head}");
    assert!(body == before.bytes(0..1_000));
    let known_tag = header(&head, "etag").unwrap().to_owned();

    // The file is replaced on the server. Its size stays; its content and its tag do not.
    *file.lock().unwrap() = FileResource::new(after);

    // A client that asks for the next part of the file it knows gets the new file, whole.
    let (head, body) = exchange(
        &mut client,
        &format!("Range: bytes=1000-1999\r\nIf-Range: {known_tag}\r\n"),
    );
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert_ne!(header(&head, "etag"), Some(known_tag.as_str()));
    assert!(body == after.to_vec());

    // One that asks without a condition gets a part of the new file and can see by the tag that
    // it is another one.
    let (head, body) = exchange(&mut client, "Range: bytes=1000-1999\r\n");
    assert!(head.starts_with("HTTP/1.1 206 "), "{head}");
    assert_ne!(header(&head, "etag"), Some(known_tag.as_str()));
    assert!(body == after.bytes(1_000..2_000));
    server.assert_downloads_only();
}

#[test]
fn a_web_page_says_that_it_is_one() {
    let server = TestServer::start(|_| Reply::web_page(200, "This link has expired."));
    let mut client = RawClient::connect(server.address()).unwrap();
    let (head, body) = exchange(&mut client, "Range: bytes=0-99\r\n");

    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert_eq!(header(&head, "content-type"), Some("text/html; charset=utf-8"));
    let page = String::from_utf8(body).unwrap();
    assert!(page.starts_with("<!doctype html>"), "{page}");
    assert!(page.contains("This link has expired."), "{page}");
    server.assert_downloads_only();
}

#[test]
fn the_account_counts_what_was_sent_however_often_it_was_sent() {
    let content = Content::new(16, 4_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| file.respond(request));
    let mut client = RawClient::connect(server.address()).unwrap();

    // Nothing yet.
    let account = server.account(content.len());
    assert_eq!((account.requests, account.bytes_served), (0, 0));
    assert_eq!(account.bytes_missing, 4_000);
    assert!(!account.served_exactly_once);

    // The first thousand bytes twice, the second thousand once.
    for range in ["0-999", "0-999", "1000-1999"] {
        let (head, _) = exchange(&mut client, &format!("Range: bytes={range}\r\n"));
        assert!(head.starts_with("HTTP/1.1 206 "), "{head}");
    }
    let account = server.account(content.len());
    assert_eq!(account.requests, 3);
    assert_eq!(account.connections, 1);
    assert_eq!((account.peak_connections, account.open_connections), (1, 1));
    assert_eq!(account.bytes_served, 3_000);
    assert_eq!(account.bytes_repeated, 1_000);
    assert_eq!(account.bytes_missing, 2_000);
    assert!(!account.served_exactly_once);
    assert_eq!(account.violations, 0);

    // The rest. The file is covered now, and one part of it still went out twice.
    let (head, _) = exchange(&mut client, "Range: bytes=2000-3999\r\n");
    assert!(head.starts_with("HTTP/1.1 206 "), "{head}");
    let account = server.account(content.len());
    assert_eq!(account.bytes_served, 5_000);
    assert_eq!((account.bytes_missing, account.bytes_repeated), (0, 1_000));
    assert!(!account.served_exactly_once);

    // As one line of JSON, for a caller in another process.
    let line = account.to_json();
    assert!(
        line.starts_with('{') && line.ends_with('}') && !line.contains('\n'),
        "{line}"
    );
    for field in [
        "\"requests\":4",
        "\"connections\":1",
        "\"peak_connections\":1",
        "\"open_connections\":1",
        "\"turned_away\":0",
        "\"failed_handshakes\":0",
        "\"violations\":0",
        "\"bytes_served\":5000",
        "\"served_exactly_once\":false",
        "\"bytes_missing\":0",
        "\"bytes_repeated\":1000",
    ] {
        assert!(line.contains(field), "{field} is not in {line}");
    }
}

#[test]
fn a_file_that_was_fetched_once_and_whole_is_served_exactly_once() {
    let content = Content::new(17, 3_000);
    let file = FileResource::new(content);
    let server = TestServer::start(move |request| file.respond(request));
    let mut client = RawClient::connect(server.address()).unwrap();
    for range in ["0-1499", "1500-2999"] {
        let _ = exchange(&mut client, &format!("Range: bytes={range}\r\n"));
    }
    let account = server.account(content.len());
    assert!(account.served_exactly_once, "{account:?}");
    assert_eq!(account.bytes_served, 3_000);
}
