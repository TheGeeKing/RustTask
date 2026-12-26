//! Runs the updater against a small local server and files of its own.
//!
//! The fixtures were signed with a key made for these tests; it was thrown away afterwards.
use rusttask::update::*;
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::PathBuf,
    process::Command,
    sync::{Arc, Mutex},
    thread,
};

const KEY: &str = include_str!("fixtures/test.pub");
const SIGNATURE: &str = include_str!("fixtures/rusttask.exe.minisig");
const OTHER_PRODUCT: &str = include_str!("fixtures/other.minisig");
const PROGRAM: &[u8] = b"not really a program";
const SIGNATURE_PATH: &str = "/latest/download/rusttask.exe.minisig";
const PROGRAM_PATH: &str = "/download/v9.9.9/rusttask.exe";

/// Serves the given files and returns its address and the paths asked for so far.
fn serve(files: Vec<(&'static str, Vec<u8>)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let files: HashMap<_, _> = files.into_iter().collect();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&asked);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("connection");
            let mut lines = BufReader::new(stream.try_clone().expect("clone")).lines();
            let first = lines.next().expect("request").expect("text");
            for line in lines {
                if line.expect("text").is_empty() {
                    break;
                }
            }
            let path = first.split(' ').nth(1).expect("path").to_string();
            let (status, body) = match files.get(path.as_str()) {
                Some(body) => ("200 OK", body.as_slice()),
                None => ("404 Not Found", &[][..]),
            };
            log.lock().expect("log").push(path);
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            // A client that has seen enough may hang up first.
            let _ = stream
                .write_all(head.as_bytes())
                .and_then(|()| stream.write_all(body));
        }
    });
    (base, asked)
}

fn version(s: &str) -> Version {
    s.parse().expect("version")
}

fn check(files: Vec<(&'static str, Vec<u8>)>, current: &str) -> Result<Option<Update>, Error> {
    let (base, _) = serve(files);
    Source::new(&base, KEY)
        .expect("key")
        .newer_than(version(current))
}

fn release(signature: &str, program: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
    vec![
        (SIGNATURE_PATH, signature.into()),
        (PROGRAM_PATH, program.into()),
    ]
}

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("rusttask-{name}-{}", std::process::id()));
        fs::create_dir_all(&path).expect("folder");
        Self(path)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn accepts_a_newer_signed_release() {
    let update = check(release(SIGNATURE, PROGRAM), "0.1.0").expect("trusted");
    assert_eq!(update.expect("newer").version(), version("9.9.9"));
}

#[test]
fn leaves_the_program_alone_when_nothing_is_newer() {
    for current in ["9.9.9", "10.0.0"] {
        let (base, asked) = serve(release(SIGNATURE, PROGRAM));
        let source = Source::new(&base, KEY).expect("key");
        assert!(source.newer_than(version(current)).expect("ok").is_none());
        assert_eq!(*asked.lock().expect("log"), [SIGNATURE_PATH], "{current}");
    }
}

#[test]
fn refuses_a_program_that_was_not_signed() {
    let result = check(release(SIGNATURE, b"something else entirely"), "0.1.0");
    assert!(matches!(result, Err(Error::Untrusted)));
}

#[test]
fn refuses_an_old_release_relabelled_as_new() {
    let relabelled = SIGNATURE.replace("rusttask 9.9.9", "rusttask 9.9.8");
    let files = vec![
        (SIGNATURE_PATH, relabelled.into_bytes()),
        ("/download/v9.9.8/rusttask.exe", PROGRAM.to_vec()),
    ];
    assert!(matches!(check(files, "0.1.0"), Err(Error::Untrusted)));
}

#[test]
fn refuses_a_signature_from_another_key() {
    // Same algorithm and key number, different key.
    let other = KEY.replace("z03HMlVR", "z03HMlVA");
    assert_ne!(other, KEY);
    let (base, _) = serve(release(SIGNATURE, PROGRAM));
    let source = Source::new(&base, &other).expect("key");
    assert!(matches!(
        source.newer_than(version("0.1.0")),
        Err(Error::Untrusted)
    ));
}

#[test]
fn refuses_what_is_no_rusttask_release() {
    for signature in [OTHER_PRODUCT, "", "<html>Sign in to the Wi-Fi</html>"] {
        let result = check(release(signature, PROGRAM), "0.1.0");
        assert!(matches!(result, Err(Error::Malformed)), "{signature}");
    }
    let huge = "x".repeat(1 << 20);
    let result = check(release(&huge, PROGRAM), "0.1.0");
    assert!(matches!(result, Err(Error::TooLarge)));
}

#[test]
fn reports_a_missing_release_and_a_missing_server() {
    assert!(matches!(check(vec![], "0.1.0"), Err(Error::Status(404))));
    // A port that was free a moment ago and has nobody listening now.
    let port = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", port.local_addr().expect("address"));
    drop(port);
    let source = Source::new(&base, KEY).expect("key");
    assert!(matches!(
        source.newer_than(version("0.1.0")),
        Err(Error::Network(_))
    ));
}

#[test]
fn replaces_a_program_while_it_runs() {
    let folder = Folder::new("install");
    let exe = folder.0.join("victim.exe");
    let ping = PathBuf::from(std::env::var_os("SystemRoot").expect("Windows")).join("System32");
    fs::copy(ping.join("ping.exe"), &exe).expect("copy");
    let mut running = Command::new(&exe)
        .args(["-n", "60", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("spawn");

    let update = check(release(SIGNATURE, PROGRAM), "0.1.0")
        .expect("trusted")
        .expect("newer");
    let installed = update.install(&exe);
    let in_use = clean_up(&exe);
    let unfinished = is_unfinished(&exe);
    let _ = running.kill();
    let _ = running.wait();

    installed.expect("installed");
    assert_eq!(fs::read(&exe).expect("read"), PROGRAM);
    assert!(!in_use, "the old program was still running");
    assert!(unfinished);
    assert!(clean_up(&exe), "nothing holds the old program any more");
    assert!(!is_unfinished(&exe));
    let left: Vec<_> = fs::read_dir(&folder.0).expect("list").collect();
    assert_eq!(left.len(), 1);
}

#[test]
fn a_failed_install_keeps_the_program() {
    let folder = Folder::new("failed");
    let exe = folder.0.join("victim.exe");
    fs::write(&exe, "old").expect("write");
    // A folder in the way of the old program's new name.
    fs::create_dir(folder.0.join("victim.exe.old")).expect("folder");
    let update = check(release(SIGNATURE, PROGRAM), "0.1.0")
        .expect("trusted")
        .expect("newer");
    assert!(matches!(update.install(&exe), Err(Error::Install(_))));
    assert_eq!(fs::read(&exe).expect("read"), b"old");
    assert!(!folder.0.join("victim.exe.new").exists());
}
