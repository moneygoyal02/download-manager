//! `dlm-engine serve`: the download service of the desktop program on a data folder of its own,
//! speaking the engine's protocol on standard input and output (docs/phase-5a-plan.md,
//! section 4.10; docs/roadmap.md, D52).
//!
//! The other commands of this harness call the engine directly: one run, one engine, a few
//! downloads. This one starts what the desktop program starts, the service host with its router,
//! its download service, its database and its log, and hands its two streams to
//! `service_host::lines`. The kill loop, the scripts and the measurements drive the service
//! through it, so that what they try is what the desktop program contains. It is the beginning
//! of the engine process of Phase 7, which adds the endpoint; until then nobody but the program
//! that started it can talk to it, and it listens on nothing.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use platform_services::{AppPaths, cloud};
use service_host::lines::{self, Ended};
use service_host::{HostConfig, HostError, ServiceHost, logging};

use crate::run::{EXIT_COMPLETED, EXIT_FAILED};

/// Serves the protocol on `input` and `output` with a service on `data_dir`, until the input
/// ends or the engine was asked to shut down. Returns the exit code of the program.
///
/// It blocks the thread that calls it, which must not be one of a runtime: the service has its
/// own, and waits for it to end.
pub fn serve(data_dir: &Path, input: impl Read + Send + 'static, output: impl Write + Send + 'static) -> u8 {
    serve_beside(data_dir, cloud::cloud_sync_roots(), input, output)
}

/// [`serve`], told which folders a cloud client synchronises.
fn serve_beside(
    data_dir: &Path,
    cloud_sync_roots: Vec<PathBuf>,
    input: impl Read + Send + 'static,
    output: impl Write + Send + 'static,
) -> u8 {
    // Named in full: the engine says where its folders are, and a folder that a cloud client
    // synchronises is told by its whole path.
    let folder = std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    // Asked here as well as by the host, which asks before it makes anything: the log is begun
    // before the host is, and nothing is to be made in a folder that is refused.
    if cloud::is_inside_any(&folder, &cloud_sync_roots) {
        eprintln!("dlm-engine: {}", HostError::DataFolderIsSynchronised(folder));
        return EXIT_FAILED;
    }
    // The names of the files in a data folder are the application's own; its log and what it
    // may cache go below it.
    let paths = AppPaths {
        logs_dir: folder.join("logs"),
        cache_dir: folder.join("cache"),
        data_dir: folder,
    };
    // The log of the engine, as the desktop program keeps it. It is begun first, so that it
    // holds what the start finds. A program has one log: where it has one already, or none can
    // be begun, the service runs without.
    let _log = match logging::init(&paths.logs_dir) {
        Ok(log) => Some(log),
        Err(error) => {
            eprintln!("dlm-engine: the log could not be begun: {error}");
            None
        }
    };
    let mut config = HostConfig::new(paths);
    config.cloud_sync_roots = cloud_sync_roots;
    let host = match ServiceHost::start(config) {
        Ok(host) => host,
        Err(error) => {
            // Another engine holds the folder, or the folder or its database cannot be used.
            eprintln!("dlm-engine: the service could not be started: {error}");
            return EXIT_FAILED;
        }
    };
    match lines::serve(host, input, output) {
        Ok(Ended::InputEnded | Ended::ShutDown) => EXIT_COMPLETED,
        Ok(Ended::OutputLost) => {
            eprintln!(
                "dlm-engine: what the service had to say could not be written. The engine was ended in order: \
                 what was at work is queued for the next start"
            );
            EXIT_FAILED
        }
        // The threads of the lines could not be started, or the service failed.
        Err(error) => {
            eprintln!("dlm-engine: {error}");
            EXIT_FAILED
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::{Duration, Instant};

    use platform_services::FolderLock;
    use serde_json::{Value, json};
    use test_support::{Content, FileResource, TestServer, hex, scratch_dir, sha256_of_file};

    use super::*;

    /// An output that keeps what is written to it, for the test to read.
    #[derive(Clone, Default)]
    struct Kept(Arc<Mutex<Vec<u8>>>);

    impl Write for Kept {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Kept {
        /// The lines written so far, each read as JSON.
        fn lines(&self) -> Vec<Value> {
            let written = self.0.lock().unwrap().clone();
            String::from_utf8(written)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("`{line}`: {error}")))
                .collect()
        }
    }

    /// An input the test writes to while the service runs. Its end is the end of the input.
    struct Told {
        arriving: mpsc::Receiver<Vec<u8>>,
        held: Vec<u8>,
        read: usize,
    }

    impl Read for Told {
        fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
            if self.read == self.held.len() {
                match self.arriving.recv() {
                    Ok(bytes) => {
                        self.held = bytes;
                        self.read = 0;
                    }
                    Err(_) => return Ok(0),
                }
            }
            let count = into.len().min(self.held.len() - self.read);
            into[..count].copy_from_slice(&self.held[self.read..self.read + count]);
            self.read += count;
            Ok(count)
        }
    }

    fn request(id: u64, method: &str, params: Value) -> String {
        let mut request = json!({ "v": 1, "id": id, "method": method });
        if !params.is_null() {
            request["params"] = params;
        }
        format!("{request}\n")
    }

    fn hello(id: u64) -> String {
        request(
            id,
            "engine.hello",
            json!({ "protocols": [1], "client": { "role": "cli", "name": "test", "version": "0" } }),
        )
    }

    /// The folders of a service on `data`, as `serve` lays them out.
    fn folders_of(data: &Path) -> AppPaths {
        AppPaths {
            data_dir: data.to_path_buf(),
            logs_dir: data.join("logs"),
            cache_dir: data.join("cache"),
        }
    }

    /// The names of what a folder holds, in the order of the alphabet.
    fn names_in(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_protocol_is_answered_and_the_end_of_the_input_ends_the_program_with_zero() {
        let scratch = scratch_dir();
        // A folder that is not there is made.
        let data = scratch.path().join("not").join("there").join("yet");
        let input = format!("{}{}", hello(1), request(2, "engine.info", Value::Null));
        let output = Kept::default();

        let code = serve_beside(
            &data,
            Vec::new(),
            std::io::Cursor::new(input.into_bytes()),
            output.clone(),
        );

        assert_eq!(code, EXIT_COMPLETED);
        let lines = output.lines();
        assert_eq!(lines.len(), 2, "{lines:?}");
        let by_id = |id: u64| lines.iter().find(|line| line["id"] == id).unwrap();
        assert_eq!(by_id(1)["result"]["role"], "cli");
        // The folders of the service are those of the data folder, named in full.
        let paths = &by_id(2)["result"]["paths"];
        assert_eq!(paths["data_dir"], data.to_str().unwrap());
        assert_eq!(paths["logs_dir"], data.join("logs").to_str().unwrap());
        assert_eq!(paths["cache_dir"], data.join("cache").to_str().unwrap());
        let database = folders_of(&data).database_file();
        assert_eq!(paths["database_file"], database.to_str().unwrap());
        // The database is there and was closed: no log of it is left. The lock is free.
        assert!(database.is_file());
        let names = names_in(&data);
        assert!(names.iter().all(|name| !name.ends_with("-wal")), "{names:?}");
        drop(FolderLock::acquire(&data).unwrap());
    }

    #[test]
    fn a_folder_that_another_engine_holds_ends_the_program_at_once_with_one() {
        let scratch = scratch_dir();
        let data = scratch.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let held = FolderLock::acquire(&data).unwrap();
        let output = Kept::default();
        let began = Instant::now();

        // The input is never ended: the program ends because it cannot start.
        let (_never, arriving) = mpsc::channel();
        let input = Told {
            arriving,
            held: Vec::new(),
            read: 0,
        };
        let code = serve_beside(&data, Vec::new(), input, output.clone());

        assert_eq!(code, EXIT_FAILED);
        assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
        assert!(output.lines().is_empty());
        // Nothing of the engine that holds the folder was touched: no database was made.
        assert!(!folders_of(&data).database_file().exists());
        drop(held);
    }

    #[test]
    fn a_folder_that_a_cloud_client_synchronises_is_refused_and_nothing_is_made_in_it() {
        let scratch = scratch_dir();
        let synchronised = scratch.path().join("Cloud");
        std::fs::create_dir_all(&synchronised).unwrap();
        let data = synchronised.join("engine").join("data");
        let output = Kept::default();

        let code = serve_beside(
            &data,
            vec![synchronised.clone()],
            std::io::Cursor::new(hello(1).into_bytes()),
            output.clone(),
        );

        assert_eq!(code, EXIT_FAILED);
        assert!(output.lines().is_empty());
        assert!(
            names_in(&synchronised).is_empty(),
            "{:?}",
            names_in(&synchronised)
        );
    }

    #[test]
    fn a_download_that_is_given_through_the_protocol_arrives_as_its_server_has_it() {
        const SIZE: u64 = 3 * 1024 * 1024 + 17;
        let scratch = scratch_dir();
        let data = scratch.path().join("data");
        let downloads = scratch.path().join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let content = Content::new(12, SIZE);
        let file = FileResource::new(content);
        let server = TestServer::start(move |request| file.respond(request));

        let (tell, arriving) = mpsc::channel();
        let input = Told {
            arriving,
            held: Vec::new(),
            read: 0,
        };
        let output = Kept::default();
        let serving = {
            let (data, output) = (data.clone(), output.clone());
            std::thread::spawn(move || serve_beside(&data, Vec::new(), input, output))
        };
        let mut said = hello(1);
        // To the server of the test, whatever the proxy setting of this machine is.
        said.push_str(&request(
            2,
            "settings.set",
            json!({ "engine": { "proxy": { "kind": "none" } } }),
        ));
        said.push_str(&request(
            3,
            "events.subscribe",
            json!({ "topics": ["downloads"] }),
        ));
        said.push_str(&request(
            4,
            "downloads.add",
            json!({
                "url": server.url("/through-serve.bin"),
                "options": {
                    "folder": downloads.to_str().unwrap(),
                    "digest": format!("sha-256:{}", content.sha256_hex()),
                },
            }),
        ));
        tell.send(said.into_bytes()).unwrap();

        // The service says when the download is complete.
        let deadline = Instant::now() + Duration::from_secs(60);
        let completed = loop {
            let lines = output.lines();
            if let Some(row) = lines
                .iter()
                .find(|line| line["event"] == "download.updated" && line["data"]["state"] == "completed")
            {
                break row["data"].clone();
            }
            assert!(
                Instant::now() < deadline,
                "the download did not complete: {lines:#?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(completed["downloaded_size"], SIZE);
        assert_eq!(completed["integrity"], "hash_verified");

        drop(tell);
        assert_eq!(serving.join().unwrap(), EXIT_COMPLETED);
        let lines = output.lines();
        for id in 1..=4 {
            let answer = lines.iter().find(|line| line["id"] == id).unwrap();
            assert_eq!(answer["ok"], true, "{answer}");
        }
        let arrived = downloads.join("through-serve.bin");
        assert_eq!(hex(&sha256_of_file(&arrived).unwrap()), content.sha256_hex());
        assert_eq!(names_in(&downloads), ["through-serve.bin"]);
        // The service asked the server of the test for the file, and for nothing else.
        assert!(
            server
                .requests()
                .iter()
                .all(|request| request.path() == "/through-serve.bin")
        );
    }
}
