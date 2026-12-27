//! Runs against the real system; only ends processes it started itself.
use rusttask::{
    control::*,
    gpu::GpuMonitor,
    hardware::{HardwareMonitor, Machine},
    model::{Extra, Forest},
    sys::*,
};
use std::{
    process::{Child, Command, Stdio},
    thread::sleep,
    time::Duration,
};

struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn find(snap: &Snapshot, pid: u32) -> Option<&Proc> {
    snap.procs.iter().find(|p| p.key.pid == pid)
}

#[test]
fn sees_itself_with_sane_numbers() {
    let mut s = Sampler::new();
    s.sample().expect("first");
    let until = std::time::Instant::now() + Duration::from_millis(400);
    while std::time::Instant::now() < until {}
    let snap = s.sample().expect("second");
    let me = find(&snap, std::process::id()).expect("own process listed");
    assert!(me.name.starts_with("live-"), "{}", me.name);
    assert!(me.cpu > 0.0 && me.cpu <= 100.0, "{}", me.cpu);
    assert!(me.memory > 100_000 && me.memory < 1 << 30, "{}", me.memory);
    assert!((0.0..=100.0).contains(&snap.cpu));
    assert!(image_path(me.key).expect("path").ends_with(".exe"));
}

#[test]
fn ends_a_whole_tree_and_nothing_with_a_stale_key() {
    let root = Guard(
        Command::new("cmd")
            .args(["/c", "ping -n 60 127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn"),
    );
    sleep(Duration::from_millis(1500));
    let snap = Sampler::new().sample().expect("sample");
    let forest = Forest::new(snap.procs, &Extra::default());
    let i = forest
        .procs
        .iter()
        .position(|p| p.key.pid == root.0.id())
        .expect("root listed");
    let keys: Vec<Key> = forest
        .subtree(i)
        .iter()
        .map(|&i| forest.procs[i].key)
        .collect();
    assert!(
        forest
            .subtree(i)
            .iter()
            .any(|&i| forest.procs[i].name.eq_ignore_ascii_case("ping.exe"))
    );

    let stale = Key {
        created: keys[0].created + 1,
        ..keys[0]
    };
    assert_eq!(end_process(stale), Err(EndError::Gone));

    for &k in &keys {
        // conhost may leave by itself once its last client is gone.
        assert!(
            matches!(end_process(k), Ok(()) | Err(EndError::Gone)),
            "{k:?}"
        );
    }
    sleep(Duration::from_millis(500));
    let left = Sampler::new().sample().expect("sample");
    assert!(keys.iter().all(|k| left.procs.iter().all(|p| p.key != *k)));
}

#[test]
fn recognizes_critical_processes_without_touching_them() {
    let snap = Sampler::new().sample().expect("sample");
    let p = snap
        .procs
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case("svchost.exe") || p.key.pid == 4)
        .expect("system");
    assert_eq!(is_critical(Key { pid: 4, ..p.key }), Ok(true));
    if let Some(c) = snap
        .procs
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case("csrss.exe"))
    {
        // Without admin rights Windows does not answer, which must also stop us.
        assert!(matches!(
            is_critical(c.key),
            Ok(true) | Err(EndError::Denied)
        ));
    }
}

#[test]
fn reads_services_and_gpu() {
    assert!(services().iter().filter(|s| s.pid != 0).count() > 20);
    if let Some(mut g) = GpuMonitor::open() {
        sleep(Duration::from_millis(1000));
        let load = g.sample().expect("sample");
        println!(
            "gpu total {} from {} processes",
            load.total,
            load.by_pid.len()
        );
        println!("{:#?}", rusttask::gpu::adapters());
        assert!((0.0..=100.0).contains(&load.total));
        // Some drivers only count energy, so watts take a second reading.
        sleep(Duration::from_millis(1000));
        let load = g.sample().expect("sample");
        for (luid, a) in &load.adapters {
            println!("{luid} draws {:?} W", a.watts);
            assert!(a.watts.is_none_or(|w| (0.0..2000.0).contains(&w)));
        }
    }
}

#[test]
fn reads_startup_entries_and_file_details() {
    let entries = rusttask::startup::list();
    let ids: std::collections::HashSet<String> = entries.iter().map(|e| e.id()).collect();
    assert_eq!(ids.len(), entries.len());
    let (description, company) =
        version_info(r"C:\Windows\explorer.exe").expect("has version info");
    assert!(
        !description.is_empty() && company.contains("Microsoft"),
        "{description} / {company}"
    );
    let t = totals();
    assert!(t.threads > 100 && t.committed > 0 && t.committed <= t.commit_limit);
}

#[test]
fn reads_hardware() {
    let m = Machine::read();
    println!("{m:?}");
    assert!(m.sockets >= 1 && m.cores >= m.sockets && m.logical >= m.cores);
    assert!(m.base_mhz > 0 && m.installed > 1 << 28);
    let mut monitor = HardwareMonitor::new();
    monitor.open_counters();
    monitor.sample();
    sleep(Duration::from_millis(500));
    let r = monitor.sample();
    println!("{r:#?}");
    assert_eq!(r.cores.len(), m.logical.min(64));
    assert!(r.cores.iter().all(|c| (0.0..=100.0).contains(c)));
    assert!(r.disks.iter().any(|d| d.system && d.size > 0));
}

#[test]
fn changes_and_dumps_a_process() {
    let child = Guard(
        Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn"),
    );
    sleep(Duration::from_millis(300));
    let snap = Sampler::new().sample().expect("sample");
    let p = find(&snap, child.0.id()).expect("child listed");
    let low = PRIORITIES[5].1;
    set_priority(p.key, low).expect("own child");
    assert_eq!(priority(p.key), Some(low));

    let (own, all) = affinity(p.key).expect("own child");
    assert_eq!(own, all);
    set_affinity(p.key, 1).expect("own child");
    assert_eq!(affinity(p.key), Some((1, all)));

    let dump = create_dump(p.key, "rusttask-live-test.exe").expect("own child");
    let head = std::fs::read(&dump).expect("dump written");
    std::fs::remove_file(&dump).expect("dump removed");
    assert!(head.starts_with(b"MDMP"));

    let stale = Key {
        created: p.key.created + 1,
        ..p.key
    };
    assert_eq!(set_priority(stale, low), Err(EndError::Gone));
}

#[test]
fn knows_who_is_signed_in() {
    let snap = Sampler::new().sample().expect("sample");
    let me = find(&snap, std::process::id()).expect("own process listed");
    let user = user_of(me.key).expect("own user");
    assert!(!user.is_empty());
    // A build server may run tests in a service session, which has no user.
    if let Some(s) = sessions().iter().find(|s| s.id == me.session) {
        assert!(s.user.eq_ignore_ascii_case(&user), "{} / {user}", s.user);
    }
}
