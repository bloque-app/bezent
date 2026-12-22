// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: Apache-2.0 OR MIT
//! The heartbeat file: fresh, stale, absent, and removed at start (issue #61).

use std::time::{Duration, SystemTime};

use bezent_health::{Beat, Heartbeat, Unhealthy, max_age};

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("bezent-health-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

#[test]
fn a_beat_is_healthy_until_it_is_older_than_the_limit() {
    let hb = Heartbeat::new(temp("fresh"));
    hb.beat().unwrap();
    assert_eq!(hb.check(Duration::from_secs(30)), Ok(()));
    let later = SystemTime::now() + Duration::from_secs(120);
    assert!(matches!(
        hb.check_at(Duration::from_secs(30), later),
        Err(Unhealthy::Stale {
            limit_seconds: 30,
            ..
        })
    ));
}

#[test]
fn the_age_is_the_content_not_the_modification_time() {
    let path = temp("content");
    let hb = Heartbeat::new(&path);
    hb.beat_at(SystemTime::now() - Duration::from_secs(600))
        .unwrap();
    // A fresh modification time does not make an old beat fresh.
    assert!(matches!(
        hb.check(Duration::from_secs(30)),
        Err(Unhealthy::Stale { .. })
    ));
    hb.beat_at(SystemTime::now() - Duration::from_secs(10))
        .unwrap();
    assert_eq!(hb.check(Duration::from_secs(30)), Ok(()));
    // Not a time: no heartbeat.
    std::fs::write(&path, "not a time").unwrap();
    assert_eq!(
        hb.check(Duration::from_secs(30)),
        Err(Unhealthy::NoHeartbeat)
    );
}

#[test]
fn a_beat_dated_ahead_is_fresh_within_the_skew_and_stale_beyond_it() {
    let hb = Heartbeat::new(temp("ahead"));
    hb.beat_at(SystemTime::now() + Duration::from_secs(2))
        .unwrap();
    assert_eq!(hb.check(Duration::from_secs(30)), Ok(()));
    hb.beat_at(SystemTime::now() + Duration::from_secs(120))
        .unwrap();
    assert_eq!(
        hb.check(Duration::from_secs(30)),
        Err(Unhealthy::FromTheFuture)
    );
}

#[test]
fn a_beat_leaves_no_temporary_file_and_replaces_the_last() {
    let path = temp("atomic");
    let hb = Heartbeat::new(&path);
    hb.beat().unwrap();
    hb.beat().unwrap();
    let left: Vec<_> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("atomic."))
        .collect();
    assert!(left.is_empty());
    assert_eq!(hb.check(Duration::from_secs(30)), Ok(()));
}

#[test]
fn only_the_first_failure_and_the_recovery_are_reported() {
    let dir = temp("rate");
    let hb = Heartbeat::new(dir.join("inner").join("beat"));
    let failed = |first| Beat::Failed {
        kind: std::io::ErrorKind::NotFound,
        first,
    };
    assert_eq!(hb.try_beat(), failed(true));
    assert_eq!(hb.try_beat(), failed(false));
    assert_eq!(hb.try_beat(), failed(false));
    std::fs::create_dir_all(dir.join("inner")).unwrap();
    assert_eq!(hb.try_beat(), Beat::Recovered);
    assert_eq!(hb.try_beat(), Beat::Written);
}

#[test]
fn no_file_is_not_healthy() {
    let hb = Heartbeat::new(temp("absent"));
    hb.reset().unwrap();
    assert_eq!(
        hb.check(Duration::from_secs(30)),
        Err(Unhealthy::NoHeartbeat)
    );
}

#[test]
fn reset_removes_an_earlier_runs_beat() {
    let hb = Heartbeat::new(temp("earlier"));
    hb.beat().unwrap();
    hb.reset().unwrap();
    hb.reset().unwrap();
    assert_eq!(
        hb.check(Duration::from_secs(30)),
        Err(Unhealthy::NoHeartbeat)
    );
}

#[test]
fn a_beat_that_cannot_be_written_is_an_error_not_a_silence() {
    let hb = Heartbeat::new(temp("no-such-dir").join("inner").join("beat"));
    assert!(hb.beat().is_err());
}

#[test]
fn the_default_path_names_the_service_and_the_limit_is_three_intervals_and_a_pass() {
    let dir = Heartbeat::default_dir();
    assert!(dir.starts_with("/tmp") && dir.to_str().unwrap().starts_with("/tmp/bezent-"));
    assert_eq!(Heartbeat::default_path("core"), dir.join("core.health"));
    assert_eq!(
        max_age(Duration::from_secs(10), Duration::from_secs(60)),
        Duration::from_secs(90)
    );
}

#[test]
fn concurrent_beats_all_land_and_leave_no_temporary_file() {
    let path = temp("concurrent");
    let hb = std::sync::Arc::new(Heartbeat::new(&path));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let hb = hb.clone();
            std::thread::spawn(move || {
                for _ in 0..100 {
                    hb.beat().unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(hb.check(Duration::from_secs(30)), Ok(()));
    let left = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("concurrent."))
        .count();
    assert_eq!(left, 0);
}

#[test]
fn reset_removes_the_temporary_files_a_beat_left() {
    let path = temp("leftover");
    std::fs::write(path.with_file_name("leftover.1.2.tmp"), "x").unwrap();
    let hb = Heartbeat::new(&path);
    hb.beat().unwrap();
    hb.reset().unwrap();
    assert!(!path.exists());
    assert!(!path.with_file_name("leftover.1.2.tmp").exists());
}

#[test]
fn issue_166_the_default_directory_is_private_and_the_file_is_not_world_readable() {
    use std::os::unix::fs::PermissionsExt;
    let hb = Heartbeat::configured(None, &format!("test-{}", std::process::id()));
    hb.reset().unwrap();
    hb.beat().unwrap();
    assert_eq!(hb.check(Duration::from_secs(30)), Ok(()));
    let dir = Heartbeat::default_dir();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    let file = Heartbeat::default_path(&format!("test-{}", std::process::id()));
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o077,
        0
    );
    hb.reset().unwrap();
}

#[test]
fn issue_166_a_beat_never_follows_a_link_at_its_path_or_reads_through_one() {
    let target = temp("link-target");
    // A fresh, valid beat: read through the link, the check would call the service alive.
    let fresh = |when: SystemTime| {
        format!(
            "{}\n",
            when.duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_secs()
        )
    };
    let planted = fresh(SystemTime::now());
    std::fs::write(&target, &planted).unwrap();
    let link = temp("link");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&target, &link).unwrap();
    // The check refuses to read through a link: the file it points at says "alive", and the check
    // still finds no heartbeat.
    let hb = Heartbeat::new(&link);
    assert_eq!(
        Heartbeat::new(&target).check(Duration::from_secs(30)),
        Ok(()),
        "the target alone is a fresh beat"
    );
    assert_eq!(
        hb.check(Duration::from_secs(30)),
        Err(Unhealthy::NoHeartbeat)
    );
    // A beat replaces the link itself and leaves its target as it was.
    hb.beat().unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), planted);
    assert!(
        !std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(hb.check(Duration::from_secs(30)), Ok(()));
}
