use super::record::{
    publish_at, read_descriptor, record_path_for, unpublish_at, BackendDescriptor, STARTUP_GRACE_MS,
};
use super::scan::{
    find_live_backend_with_probes, loopback_port_accepts, other_backend_record_for, probe_pid,
    probe_start_marker, record_identity, scan_records, RecordIdentity, ScannedRecord,
};
use super::{chat_backend_from, wait_until_own_record_live};
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::time::{Duration, Instant};
use tempfile::tempdir;

fn record(pid: u32, port: u16, started_at_ms: i64) -> BackendDescriptor {
    BackendDescriptor {
        pid,
        port,
        started_at_ms,
        start_marker: None,
    }
}

fn record_with_marker(
    pid: u32,
    port: u16,
    started_at_ms: i64,
    start_marker: Option<i64>,
) -> BackendDescriptor {
    BackendDescriptor {
        pid,
        port,
        started_at_ms,
        start_marker,
    }
}

fn write_record(db_path: &Path, descriptor: &BackendDescriptor) {
    let path = record_path_for(db_path, descriptor.pid);
    std::fs::write(&path, serde_json::to_string(descriptor).unwrap()).unwrap();
}

#[test]
fn each_runtime_gets_its_own_record_next_to_its_database() {
    let db = Path::new("/data/libragent_v2.dev.db");
    assert_eq!(
        record_path_for(db, 4242),
        Path::new("/data/libragent_v2.dev.db.backend.4242.json")
    );
    // The `prod` and `dev` profiles keep separate record sets.
    assert_ne!(
        record_path_for(db, 1).file_name(),
        record_path_for(Path::new("/data/libragent_v2.db"), 1).file_name()
    );
}

#[test]
fn only_live_other_records_are_found_and_dead_ones_are_swept() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    write_record(&db, &record(100, 3030, 100));
    write_record(&db, &record_with_marker(200, 3131, 200, Some(5)));
    write_record(&db, &record(300, 3232, 300));

    // pid 100 is dead, pid 200 is alive on an open port, pid 300 is us.
    let found = find_live_backend_with_probes(
        &db,
        300,
        |pid| Some(pid == 200),
        |_pid| Some(5),
        |port| port == 3131,
        1_000_000_000_000,
    );
    assert_eq!(found, Some(record_with_marker(200, 3131, 200, Some(5))));
    // The dead record was swept; the live and our own records remain.
    assert!(!record_path_for(&db, 100).exists());
    assert!(record_path_for(&db, 200).exists());
    assert!(record_path_for(&db, 300).exists());
}

#[test]
fn the_newest_live_record_wins_when_two_backends_are_up() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    write_record(&db, &record_with_marker(100, 3030, 100, Some(7)));
    write_record(&db, &record_with_marker(200, 3131, 200, Some(7)));

    let found = find_live_backend_with_probes(
        &db,
        1,
        |pid| Some(pid == 100 || pid == 200),
        |_pid| Some(7),
        |port| port == 3030 || port == 3131,
        1_000_000_000_000,
    );
    assert_eq!(found, Some(record_with_marker(200, 3131, 200, Some(7))));
}

#[test]
fn an_unprovable_pid_is_skipped_but_its_record_survives() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    write_record(&db, &record(100, 3030, 100));

    let found = find_live_backend_with_probes(
        &db,
        1,
        |_pid| None,
        |_pid| None,
        |_port| true,
        1_000_000_000_000,
    );
    assert_eq!(found, None);
    assert!(record_path_for(&db, 100).exists());
}

#[test]
fn broken_records_are_skipped_without_sweeping() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    // Unreadable body.
    std::fs::write(&record_path_for(&db, 100), "not json").unwrap();
    // Content pid disagrees with the file name.
    std::fs::write(
        &record_path_for(&db, 102),
        serde_json::to_string(&record(77, 3030, 1)).unwrap(),
    )
    .unwrap();

    let found = find_live_backend_with_probes(
        &db,
        1,
        |_pid| Some(true),
        |_pid| None,
        |_port| true,
        1_000_000_000_000,
    );
    assert_eq!(found, None);
    assert!(record_path_for(&db, 100).exists());
    assert!(record_path_for(&db, 102).exists());
}

#[test]
fn publish_writes_its_own_record_beside_another_runtime_s() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    let other = record(4242, 3030, 100);
    write_record(&db, &other);

    publish_at(&db, 4040).unwrap();

    let written =
        read_descriptor(&record_path_for(&db, std::process::id())).expect("record written");
    assert_eq!(written.pid, std::process::id());
    assert_eq!(written.port, 4040);
    // The other runtime's record is untouched.
    assert_eq!(read_descriptor(&record_path_for(&db, 4242)), Some(other));
}

#[test]
fn our_own_record_is_not_another_backend() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    publish_at(&db, 3030).unwrap();

    let found = find_live_backend_with_probes(
        &db,
        std::process::id(),
        probe_pid,
        probe_start_marker,
        loopback_port_accepts,
        chrono::Utc::now().timestamp_millis(),
    );
    assert_eq!(found, None);
}

/// A real process that stays alive until killed — a stand-in for a
/// second or third LibrAgent runtime.
fn spawn_stalling_process() -> std::process::Child {
    let mut command = if cfg!(windows) {
        let mut c = std::process::Command::new("ping");
        c.args(["-n", "30", "127.0.0.1"]);
        c
    } else {
        let mut c = std::process::Command::new("sleep");
        c.arg("30");
        c
    };
    command
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("stalling process")
}

fn reap(mut child: std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// The hole the old single-path record had: the second runtime's start
/// must not hide the first one from a third runtime's recovery guard.
#[test]
fn a_third_process_still_finds_the_first_when_a_second_starts() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("libragent_v2.dev.db");

    // Two other live backends: real processes with real listening ports,
    // publishing their own records in startup order.
    let first = spawn_stalling_process();
    let first_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let first_port = first_listener.local_addr().unwrap().port();
    let first_pid = first.id();
    // Real markers of the real processes: a post-marker backend's
    // records prove identity and stay live regardless of age.
    write_record(
        &db,
        &record_with_marker(first_pid, first_port, 100, probe_start_marker(first_pid)),
    );

    let second = spawn_stalling_process();
    let second_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let second_port = second_listener.local_addr().unwrap().port();
    let second_pid = second.id();
    write_record(
        &db,
        &record_with_marker(second_pid, second_port, 200, probe_start_marker(second_pid)),
    );

    // This process is the third runtime guarding its startup recovery.
    let find = || {
        find_live_backend_with_probes(
            &db,
            std::process::id(),
            probe_pid,
            probe_start_marker,
            loopback_port_accepts,
            chrono::Utc::now().timestamp_millis(),
        )
    };

    // The second runtime's start did not hide the first one.
    let found = find().expect("both backends discoverable");
    assert_eq!(found.pid, second_pid);

    // When the second dies, the first is still discoverable.
    reap(second);
    drop(second_listener);
    let found = find().expect("first backend still discoverable");
    assert_eq!(found.pid, first_pid);

    // When the first dies too: no live backend, and both records swept.
    reap(first);
    drop(first_listener);
    assert_eq!(find(), None);
    assert!(!record_path_for(&db, first_pid).exists());
    assert!(!record_path_for(&db, second_pid).exists());
}

#[test]
fn unpublish_removes_own_record_only() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    write_record(&db, &record(100, 3030, 100));
    write_record(&db, &record(200, 3131, 200));

    unpublish_at(&db, 100).unwrap();
    assert!(!record_path_for(&db, 100).exists());
    assert!(record_path_for(&db, 200).exists());
    // Idempotent when already removed.
    unpublish_at(&db, 100).unwrap();
}

#[test]
fn host_chat_finds_its_own_backend_record() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let own = std::process::id();
    write_record(&db, &record(own, port, 1));

    let found = chat_backend_from(
        &db,
        own,
        probe_pid,
        probe_start_marker,
        loopback_port_accepts,
        chrono::Utc::now().timestamp_millis(),
    );
    assert_eq!(found.map(|d| d.port), Some(port));
    // The host is not "another" backend.
    assert!(find_live_backend_with_probes(
        &db,
        own,
        probe_pid,
        probe_start_marker,
        loopback_port_accepts,
        chrono::Utc::now().timestamp_millis(),
    )
    .is_none());
}

#[test]
fn an_unprovable_or_stale_record_is_not_another_live_backend() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    write_record(&db, &record(100, 3030, 1));
    let now_ms = 1_000_000_000_000i64;
    // A pid the probe cannot prove dead counts as nothing and is never swept:
    // `probe_pid` promises nothing is gated on a record nobody can verify.
    assert!(
        other_backend_record_for(&db, 1, |_pid| None, |_pid| None, |_port| true, now_ms).is_none()
    );
    assert!(record_path_for(&db, 100).exists());
    // A definitively dead pid counts as nothing and is swept by the unified scanner.
    assert!(other_backend_record_for(
        &db,
        1,
        |_pid| Some(false),
        |_pid| None,
        |_port| true,
        now_ms
    )
    .is_none());
    assert!(!record_path_for(&db, 100).exists());
    // Pid reuse: the pid is alive, but the recorded port never answers
    // and the record is older than the startup grace window. As
    // pre-marker residue it is swept outright (#3234).
    write_record(&db, &record(100, 3030, 1));
    assert!(other_backend_record_for(
        &db,
        1,
        |_pid| Some(true),
        |_pid| None,
        |_port| false,
        now_ms
    )
    .is_none());
    assert!(!record_path_for(&db, 100).exists());
}

/// Upgrade path for #3234: crash residue from a pre-marker build —
/// no `startMarker` — whose pid is later reused and whose port
/// answers (possibly to this very process). It can never prove its
/// writer, so past the grace window both live-record paths sweep it
/// instead of leaving `profile_has_other_backend()` stuck true.
#[test]
fn a_pre_marker_record_past_the_grace_window_is_swept_as_upgrade_residue() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    let now_ms = 1_000_000_000_000i64;

    write_record(&db, &record(100, 3030, 1));
    let found = find_live_backend_with_probes(
        &db,
        1,
        |_pid| Some(true),
        |_pid| Some(22),
        |_port| true,
        now_ms,
    );
    assert_eq!(found, None);
    assert!(!record_path_for(&db, 100).exists());

    write_record(&db, &record(100, 3030, 1));
    assert!(other_backend_record_for(
        &db,
        1,
        |_pid| Some(true),
        |_pid| Some(22),
        |_port| true,
        now_ms
    )
    .is_none());
    assert!(!record_path_for(&db, 100).exists());
}

/// Detection of a real second backend must survive the sweep: a
/// pre-marker build that is still booting (within the grace window)
/// counts even though its record can carry no marker at all.
#[test]
fn a_pre_marker_record_within_the_grace_window_still_counts() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    let now_ms = 1_700_000_000_000i64;
    write_record(&db, &record(100, 3030, now_ms - 1_000));
    assert_eq!(
        other_backend_record_for(
            &db,
            1,
            |_pid| Some(true),
            |_pid| None,
            |_port| false,
            now_ms
        ),
        Some(record_path_for(&db, 100))
    );
    assert!(record_path_for(&db, 100).exists());
}

#[test]
fn record_identity_rules() {
    assert_eq!(record_identity(Some(1), Some(1)), RecordIdentity::Proven);
    assert_eq!(
        record_identity(Some(1), Some(2)),
        RecordIdentity::ProvenDifferent
    );
    // An old record without a marker, or a platform without the marker
    // probe, proves nothing either way.
    assert_eq!(record_identity(None, Some(2)), RecordIdentity::Unknown);
    assert_eq!(record_identity(Some(1), None), RecordIdentity::Unknown);
    assert_eq!(record_identity(None, None), RecordIdentity::Unknown);
}

/// #3234: the live pid answers to `kill(2)` (on Linux even a thread id
/// of an unrelated process can) and the recorded port accepts — the
/// current process may itself accept it — yet the start marker proves
/// the pid now belongs to a different process. Not a live backend, and
/// swept so it can never block startup recovery again.
#[test]
fn a_live_pid_that_is_not_the_record_writer_is_not_live_and_is_swept() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    write_record(&db, &record_with_marker(100, 3030, 1, Some(11)));

    let found = find_live_backend_with_probes(
        &db,
        1,
        |_pid| Some(true),
        |_pid| Some(22),
        |_port| true,
        1_000_000_000_000,
    );
    assert_eq!(found, None);
    assert!(!record_path_for(&db, 100).exists());

    write_record(&db, &record_with_marker(100, 3030, 1, Some(11)));
    let now_ms = 1_000_000_000_000i64;
    assert!(other_backend_record_for(
        &db,
        1,
        |_pid| Some(true),
        |_pid| Some(22),
        |_port| true,
        now_ms
    )
    .is_none());
    assert!(!record_path_for(&db, 100).exists());
}

/// The identity check must not weaken detection of a real second
/// backend: a matching marker keeps a record live.
#[test]
fn a_record_marked_by_the_live_pid_owner_counts_as_live() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    write_record(&db, &record_with_marker(100, 3030, 1, Some(11)));

    let found = find_live_backend_with_probes(
        &db,
        1,
        |_pid| Some(true),
        |_pid| Some(11),
        |_port| true,
        1_000_000_000_000,
    );
    assert_eq!(found, Some(record_with_marker(100, 3030, 1, Some(11))));
    assert!(record_path_for(&db, 100).exists());

    let now_ms = 1_000_000_000_000i64;
    assert_eq!(
        other_backend_record_for(
            &db,
            1,
            |_pid| Some(true),
            |_pid| Some(11),
            |_port| true,
            now_ms
        ),
        Some(record_path_for(&db, 100))
    );
    assert!(record_path_for(&db, 100).exists());
}

/// A published record's marker must match a fresh probe of the
/// publishing process, or every self-check would sweep live records.
/// (On platforms without the marker probe both sides are `None`.)
#[test]
fn a_published_record_matches_the_publishing_process() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    publish_at(&db, 4040).unwrap();

    let written =
        read_descriptor(&record_path_for(&db, std::process::id())).expect("record written");
    assert_ne!(
        record_identity(written.start_marker, probe_start_marker(std::process::id())),
        RecordIdentity::ProvenDifferent
    );
}

#[test]
fn a_booting_backend_counts_until_its_grace_window_passes() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    let now_ms = 1_700_000_000_000i64;
    write_record(&db, &record(100, 3030, now_ms - 1_000));
    // Port not answering yet, but the record was published a second ago:
    // that backend may still be binding its HTTP server.
    assert_eq!(
        other_backend_record_for(
            &db,
            1,
            |_pid| Some(true),
            |_pid| None,
            |_port| false,
            now_ms
        ),
        Some(record_path_for(&db, 100))
    );
    // Past the grace window the same record is stale and must not count.
    assert!(other_backend_record_for(
        &db,
        1,
        |_pid| Some(true),
        |_pid| None,
        |_port| false,
        now_ms + STARTUP_GRACE_MS
    )
    .is_none());
}

#[test]
fn a_different_database_is_not_this_profile() {
    let dir = tempdir().unwrap();
    let primary = dir.path().join("libragent_v2.db");
    let isolated = dir.path().join("other.db");
    write_record(&primary, &record_with_marker(100, 3030, 1, Some(9)));
    let now_ms = 1_000_000_000_000i64;
    assert!(other_backend_record_for(
        &primary,
        1,
        |_pid| Some(true),
        |_pid| Some(9),
        |_port| true,
        now_ms
    )
    .is_some());
    assert!(other_backend_record_for(
        &isolated,
        1,
        |_pid| Some(true),
        |_pid| None,
        |_port| true,
        now_ms
    )
    .is_none());
}

#[test]
fn scan_records_classifies_each_record_state_once() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("app.db");
    let now_ms = 1_700_000_000_000i64;

    let live_desc = record_with_marker(10, 3010, now_ms - 60_000, Some(10));
    let booting_desc = record_with_marker(20, 3020, now_ms - 1_000, Some(20));
    let stale_desc = record_with_marker(30, 3030, now_ms - 60_000, Some(30));

    write_record(&db, &record(1, 3001, now_ms)); // Own
    write_record(&db, &live_desc); // Live
    write_record(&db, &booting_desc); // Booting
    write_record(&db, &stale_desc); // Stale (marked, closed port, past grace)
    write_record(&db, &record(40, 3040, now_ms)); // Swept (dead pid)
    write_record(&db, &record(50, 3050, now_ms)); // Unprovable (probe returns None)
    std::fs::write(record_path_for(&db, 60), "bad json").unwrap(); // Broken

    let results: Vec<ScannedRecord> = scan_records(
        &db,
        1,
        |pid| match pid {
            40 => Some(false),
            50 => None,
            _ => Some(true),
        },
        |pid| Some(i64::from(pid)),
        |port| port == 3010,
        now_ms,
    )
    .collect();

    assert!(results.contains(&ScannedRecord::Own));
    assert!(results.contains(&ScannedRecord::Live {
        path: record_path_for(&db, 10),
        descriptor: live_desc,
    }));
    assert!(results.contains(&ScannedRecord::Booting {
        path: record_path_for(&db, 20),
        descriptor: booting_desc,
    }));
    assert!(results.contains(&ScannedRecord::Stale));
    assert!(results.contains(&ScannedRecord::Swept));
    assert!(results.contains(&ScannedRecord::Unprovable));
    assert!(results.contains(&ScannedRecord::Broken));
    assert_eq!(results.len(), 7);

    // Only the dead record was swept; all others remain on disk.
    assert!(!record_path_for(&db, 40).exists());
    assert!(record_path_for(&db, 1).exists());
    assert!(record_path_for(&db, 10).exists());
    assert!(record_path_for(&db, 20).exists());
    assert!(record_path_for(&db, 30).exists());
    assert!(record_path_for(&db, 50).exists());
    assert!(record_path_for(&db, 60).exists());
}

/// Serializes tests that read or write the process-global
/// `HTTP_BIND_ERROR` slot so a parallel test cannot drain it between
/// `note_http_bind_error` and `take_http_bind_error` (#2823).
static HTTP_BIND_ERROR_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn a_recorded_bind_error_ends_the_startup_wait_early() {
    // Hold the lock for the whole note -> wait -> take sequence, and
    // drain any leftover slot first so the starting state is exact.
    let _serial = HTTP_BIND_ERROR_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    super::super::take_http_bind_error();
    // With no live record of ours, the startup wait must surface the
    // bind error recorded by the failed HTTP init instead of waiting
    // out the full timeout (#2823).
    super::super::note_http_bind_error("simulated bind failure".to_string());
    let started = Instant::now();
    let err = wait_until_own_record_live(Duration::from_secs(30))
        .expect_err("a recorded bind error must end the wait");
    assert_eq!(err, "simulated bind failure");
    assert!(started.elapsed() < Duration::from_secs(5));
    // The slot is consumed; nothing is left over for a later startup.
    assert!(super::super::take_http_bind_error().is_none());
}
