//! The watcher stands in as a channel the test sends paths into.

use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use super::*;
use crate::world::World;

/// mini tracks ~/.zshrc; the plan judges paths in its home.
fn live() -> (World, Live, Sender<PathBuf>, PathBuf) {
    let (world, mini, _laptop) = World::new(&[(".zshrc", "export EDITOR=vim\n")]);
    let (send, paths) = mpsc::channel();
    let mut live = Live::new(paths);
    live.set_plan(mini.watch_plan().unwrap());
    let home = mini.env().home.clone();
    (world, live, send, home)
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn a_change_that_counts_is_due_once_the_disk_is_quiet() {
    let (_world, mut live, send, home) = live();
    let start = Instant::now();
    assert!(!live.due(start));

    send.send(home.join(".zshrc")).unwrap();
    assert!(!live.due(start), "not yet");
    assert!(!live.due(start + ms(299)));
    assert!(live.due(start + ms(300)));
    assert!(!live.due(start + ms(301)), "once");
}

#[test]
fn every_change_in_a_burst_starts_the_wait_again() {
    let (_world, mut live, send, home) = live();
    let start = Instant::now();
    send.send(home.join(".zshrc")).unwrap();
    assert!(!live.due(start));

    send.send(home.join(".zshrc")).unwrap();
    assert!(!live.due(start + ms(200)));
    assert!(!live.due(start + ms(400)));
    assert!(live.due(start + ms(500)));
}

#[test]
fn a_change_that_cant_change_status_is_dropped() {
    let (_world, mut live, send, home) = live();
    let start = Instant::now();
    send.send(home.join(".bashrc")).unwrap();
    send.send(home.join(".local/state/dotlens/sync.json"))
        .unwrap();
    assert!(!live.due(start));
    assert!(!live.due(start + ms(1000)));
}

#[test]
fn the_loop_waits_for_keys_until_a_refresh_is_due() {
    let (_world, mut live, send, home) = live();
    let start = Instant::now();
    assert!(!live.due(start));
    assert_eq!(live.wait(start), POLL);

    send.send(home.join(".zshrc")).unwrap();
    assert!(!live.due(start));
    assert_eq!(live.wait(start + ms(250)), ms(50));
    assert_eq!(live.wait(start + ms(400)), Duration::ZERO);
}

#[test]
fn a_burst_read_at_once_refreshes_once() {
    let (_world, mut live, send, home) = live();
    let start = Instant::now();
    for _ in 0..3 {
        send.send(home.join(".zshrc")).unwrap();
    }
    assert!(!live.due(start));
    assert!(live.due(start + ms(300)));
    assert!(!live.due(start + ms(600)), "nothing left over");
}

fn notice(kind: NoticeKind, text: &str) -> Notice {
    Notice {
        kind,
        text: text.into(),
        warning: None,
    }
}

#[test]
fn a_success_or_info_notice_clears_after_a_while() {
    let start = Instant::now();
    for kind in [NoticeKind::Done, NoticeKind::Info] {
        let mut expiry = Expiry::default();
        let done = notice(kind, "Captured 1 file.");
        assert!(!expiry.due(Some(&done), start));
        assert!(!expiry.due(Some(&done), start + NOTICE - ms(1)));
        assert!(expiry.due(Some(&done), start + NOTICE));
    }
}

#[test]
fn a_new_notice_starts_its_own_time() {
    let start = Instant::now();
    let mut expiry = Expiry::default();
    assert!(!expiry.due(Some(&notice(NoticeKind::Done, "one")), start));
    let later = start + ms(5000);
    assert!(!expiry.due(Some(&notice(NoticeKind::Done, "two")), later));
    assert!(!expiry.due(Some(&notice(NoticeKind::Done, "two")), start + NOTICE));
    assert!(expiry.due(Some(&notice(NoticeKind::Done, "two")), later + NOTICE));
}

#[test]
fn an_error_stays_until_the_next_notice() {
    let start = Instant::now();
    let mut expiry = Expiry::default();
    let failed = notice(
        NoticeKind::Error,
        "Another dotlens is working on this repo.",
    );
    assert!(!expiry.due(Some(&failed), start));
    assert!(!expiry.due(Some(&failed), start + NOTICE * 10));
    assert!(!expiry.due(None, start + NOTICE * 10));
}
