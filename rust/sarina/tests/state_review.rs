//! The memory review queue where the Go build's fixture does not go (docs/RUST_PORT.md "Differences from Go"): a file
//! that cannot be used is an error and is kept aside, never written over; the file never grows past what is read; a
//! proposal is bounded when it is made; a review that ends while another is decided loses neither. Made-up workspaces
//! and homes; the memory's gate is the test's own.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Output;
use std::sync::Arc;

use common::{names, sarina, shown, Top};
use sarina::memory::review::{build_proposal, Proposal, Queue, MAX_RATIONALE_CHARS, STATUS_BLOCKED, STATUS_PENDING};
use sarina::memory::{Runtime, MAX_ENTRY_CHARS};
use serde_json::{json, Value};

fn proposal(id: &str, status: &str, content: &str) -> Proposal {
    Proposal {
        entry_id: id.into(),
        session_id: "s".into(),
        scope: "agent".into(),
        action: "add".into(),
        content: Some(content.into()),
        rationale: "seen".into(),
        status: status.into(),
        created_at: "t".into(),
        ..Proposal::default()
    }
}

/// A memory whose gate is the test's own (the real one may ask Heimdall).
fn memory(ws: &str, home: &str) -> Runtime {
    let mut rt = Runtime::from_workspace(ws, home);
    rt.scanner = Some(Arc::new(|_: &str| (false, String::new())));
    rt
}

#[test]
fn a_queue_file_that_cannot_be_used_is_kept_aside_never_written_over() {
    let top = Top::new("queue-unusable");
    let home = top.dir("home");
    let huge = {
        let mut b = br#"{"entries":[]}"#.to_vec();
        b.resize((1 << 20) + 1, b' ');
        b
    };
    let cases: [(&str, &[u8], &str); 4] = [
        ("garbage", b"{\"entries\":", "does not read as a review queue"),
        ("not-a-queue", b"[1]", "does not read as a review queue"),
        ("not-text", b"\xff\xfe\x00", "does not read as a review queue"),
        ("huge", &huge, "is larger than 1048576 bytes"),
    ];
    for (name, stored, why) in cases {
        let ws = top.dir(&format!("{name}/ws"));
        let q = Queue::from_workspace(ws.to_str().unwrap());
        let rt = memory(ws.to_str().unwrap(), home.to_str().unwrap());
        std::fs::create_dir_all(Path::new(&q.path).parent().unwrap()).unwrap();
        std::fs::write(&q.path, stored).unwrap();

        // every reader says so; approve and reject change nothing
        for err in [
            q.load().err(),
            q.pending().err(),
            q.get("mem_a").err(),
            q.render_summary().err(),
            q.approve("mem_a", &rt).err(),
            q.reject("mem_a").err(),
        ] {
            let err = err.unwrap_or_else(|| panic!("{name}: read as a queue"));
            assert!(err.contains(why) && err.contains(&q.path), "{name}: {err}");
        }
        assert!(q.reject("mem_a").unwrap_err().starts_with("cannot use the review queue, so nothing was changed: "));
        assert_eq!(std::fs::read(&q.path).unwrap(), stored, "{name}");
        assert_eq!(q.add(&[]), Ok(vec![]));
        assert_eq!(std::fs::read(&q.path).unwrap(), stored, "{name}");

        // the next review keeps the file aside, starts a new queue and says both
        let notes = q.add(&[proposal("mem_a", STATUS_PENDING, "The build uses cargo.")]).unwrap();
        let aside = format!("{}.unreadable-1", q.path);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].starts_with("the stored review queue could not be used (") && notes[0].contains(why), "{}", notes[0]);
        assert!(notes[0].ends_with(&format!("it is kept as {aside} and a new queue was started")), "{}", notes[0]);
        assert_eq!(std::fs::read(&aside).unwrap(), stored, "{name}: the file's bytes are kept");
        assert_eq!(q.pending().unwrap(), [proposal("mem_a", STATUS_PENDING, "The build uses cargo.")]);
        // and once more: a second unusable file gets a name of its own
        std::fs::write(&q.path, stored).unwrap();
        assert!(q.add(&[proposal("mem_b", STATUS_PENDING, "x")]).unwrap()[0].contains(".unreadable-2 "));
        assert_eq!(std::fs::read(&aside).unwrap(), stored);
        assert_eq!(
            names(Path::new(&q.path).parent().unwrap()),
            ["pending_review.json", "pending_review.json.unreadable-1", "pending_review.json.unreadable-2"]
        );
    }

    // a queue the system will not show (here: no permission to read it) may be a good one: it stays where it is, under
    // its name, and the review's proposals are not stored (whoever may read every file is not refused: nothing to see)
    // SAFETY: geteuid only reads
    if unsafe { libc::geteuid() } != 0 {
        let ws = top.dir("no-permission/ws");
        let q = Queue::from_workspace(ws.to_str().unwrap());
        q.add(&[proposal("mem_a", STATUS_PENDING, "The build uses cargo.")]).unwrap();
        let stored = std::fs::read(&q.path).unwrap();
        std::fs::set_permissions(&q.path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let e = q.add(&[proposal("mem_b", STATUS_PENDING, "x")]).unwrap_err();
        assert!(e.starts_with("cannot use the review queue, so nothing was changed: open ") && e.ends_with("permission denied"), "{e}");
        assert!(q.reject("mem_a").unwrap_err().ends_with("permission denied"));
        let listed = q.render_summary().unwrap_err();
        assert!(listed.ends_with("permission denied") && !listed.contains("aside"), "{listed}");
        assert_eq!(names(Path::new(&q.path).parent().unwrap()), ["pending_review.json"], "a queue that may be good was moved aside");
        std::fs::set_permissions(&q.path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read(&q.path).unwrap(), stored);
        assert_eq!(q.pending().unwrap().len(), 1);
    }

    // no file, an empty one and one of blanks are an empty queue, as they were
    for (name, stored) in [("missing", None), ("empty", Some("")), ("blank", Some(" \n"))] {
        let ws = top.dir(&format!("{name}/ws"));
        let q = Queue::from_workspace(ws.to_str().unwrap());
        if let Some(stored) = stored {
            std::fs::create_dir_all(Path::new(&q.path).parent().unwrap()).unwrap();
            std::fs::write(&q.path, stored).unwrap();
        }
        assert_eq!(q.load(), Ok(vec![]), "{name}");
        assert_eq!(q.render_summary().unwrap(), "# Memory Review Queue\n\nNo review proposals are currently stored.");
        assert_eq!(q.reject("mem_a"), Err("no pending review entry with id mem_a".into()));
        assert_eq!(q.add(&[proposal("mem_a", STATUS_PENDING, "x")]), Ok(vec![]), "{name}");
        assert_eq!(q.load().unwrap().len(), 1);
        assert_eq!(names(Path::new(&q.path).parent().unwrap()), ["pending_review.json"]);
    }
}

#[test]
fn the_queue_file_never_grows_past_what_is_read() {
    let top = Top::new("queue-bound");
    let ws = top.dir("ws");
    let q = Queue::from_workspace(ws.to_str().unwrap());
    let long = "é".repeat(MAX_ENTRY_CHARS);
    // about 9 KiB an entry as written (every é is six bytes there): 100 decided or blocked, then 12 waiting
    let mut first: Vec<Proposal> = (0..50).map(|i| proposal(&format!("old_{i}"), "approved", &long)).collect();
    first.extend((0..50).map(|i| proposal(&format!("blocked_{i}"), STATUS_BLOCKED, &long)));
    first.extend((0..12).map(|i| proposal(&format!("wait_{i}"), STATUS_PENDING, &long)));
    assert_eq!(q.add(&first), Ok(vec![]));
    assert!(std::fs::metadata(&q.path).unwrap().len() > 1_000_000, "the made-up queue must be near the bound");
    // the next review does not fit: the oldest decided and blocked entries go, no waiting one
    let more: Vec<Proposal> = (0..5).map(|i| proposal(&format!("new_{i}"), STATUS_PENDING, &long)).collect();
    assert_eq!(q.add(&more), Ok(vec![]));
    assert!(std::fs::metadata(&q.path).unwrap().len() <= 1 << 20);
    let all = q.load().unwrap();
    assert_eq!(all.iter().filter(|p| p.status == STATUS_PENDING).count(), 17);
    assert!(all.len() < 117 && all[0].entry_id != "old_0", "{} entries, the first {}", all.len(), all[0].entry_id);
    assert_eq!(all.last().unwrap().entry_id, "new_4");
    // nobody reviews: when only waiting entries are left, the oldest of them go, and the review says how many
    let mut dropped = 0;
    for round in 0..30 {
        let more: Vec<Proposal> = (0..5).map(|i| proposal(&format!("r{round}_{i}"), STATUS_PENDING, &long)).collect();
        for n in q.add(&more).unwrap() {
            let words: Vec<&str> = n.split(' ').collect();
            assert!(n.starts_with("the review queue was full: the ") && n.ends_with(" oldest proposals still waiting were dropped"), "{n}");
            dropped += words[6].parse::<usize>().unwrap();
        }
        assert!(std::fs::metadata(&q.path).unwrap().len() <= 1 << 20, "round {round}");
    }
    let all = q.load().unwrap();
    assert!(dropped > 0 && all.iter().all(|p| p.status == STATUS_PENDING));
    assert_eq!(all.len() + dropped, 17 + 150);
    assert_eq!(all.last().unwrap().entry_id, "r29_4");
    assert!(!all.iter().any(|p| p.entry_id == "wait_0"));
    // a decision is still possible on a full queue
    assert_eq!(q.reject("r29_4"), Ok(()));
    assert_eq!(q.get("r29_4").unwrap().unwrap().status, "rejected");
}

#[test]
fn a_proposal_is_bounded_when_it_is_made() {
    let scan = |_: &str| (false, String::new());
    let build = |item: Value| build_proposal("s", &sarina::gojson::unmarshal_any(item.to_string().as_bytes()).0, &scan).unwrap();
    let at_bound = "é".repeat(MAX_ENTRY_CHARS);
    let p = build(json!({"scope": "agent", "action": "add", "content": at_bound, "rationale": "r".repeat(MAX_RATIONALE_CHARS)}));
    assert_eq!(
        (p.status.as_str(), p.content.as_deref(), p.rationale.len()),
        (STATUS_PENDING, Some(at_bound.as_str()), MAX_RATIONALE_CHARS)
    );
    // longer than an entry may be: an approval could never apply it, so it is queued blocked and cut
    let p = build(json!({"scope": "agent", "action": "add", "content": "é".repeat(200_000), "rationale": "ü".repeat(90_000)}));
    assert_eq!(p.status, STATUS_BLOCKED);
    assert_eq!(p.blocked_reason.as_deref(), Some("content is 200000 chars, over the 1500-char limit per entry (kept cut)"));
    assert_eq!(p.content.as_deref(), Some(at_bound.as_str()));
    assert_eq!(p.rationale, "ü".repeat(MAX_RATIONALE_CHARS));
    let p = build(json!({"scope": "user", "action": "remove", "old_text": "x".repeat(MAX_ENTRY_CHARS + 1)}));
    assert_eq!(p.blocked_reason.as_deref(), Some("old_text is 1501 chars, over the 1500-char limit per entry (kept cut)"));
    assert_eq!(p.old_text.as_ref().unwrap().len(), MAX_ENTRY_CHARS);
    assert!(p.to_json(false).len() < 2000);
}

#[test]
fn a_review_that_ends_while_another_is_decided_loses_neither() {
    let top = Top::new("queue-lock");
    let ws = top.s("ws");
    let home = top.s("home");
    std::fs::create_dir_all(&ws).unwrap();
    let q = Queue::from_workspace(&ws);
    let seeded: Vec<Proposal> = (0..40).map(|i| proposal(&format!("seed_{i}"), STATUS_PENDING, &format!("fact number {i}"))).collect();
    q.add(&seeded).unwrap();
    let ws2 = ws.clone();
    let adding = std::thread::spawn(move || {
        let q = Queue::from_workspace(&ws2);
        for i in 0..40 {
            q.add(&[proposal(&format!("added_{i}"), STATUS_PENDING, "x")]).unwrap();
        }
    });
    let (ws3, home3) = (ws.clone(), home.clone());
    let rejecting = std::thread::spawn(move || {
        let q = Queue::from_workspace(&ws3);
        let rt = memory(&ws3, &home3);
        for i in 0..40 {
            if i < 2 {
                // through the memory files' own lock, taken inside the queue's
                q.approve(&format!("seed_{i}"), &rt).unwrap();
            } else {
                q.reject(&format!("seed_{i}")).unwrap();
            }
        }
    });
    adding.join().unwrap();
    rejecting.join().unwrap();
    let all = q.load().unwrap();
    assert_eq!(all.len(), 80);
    for i in 0..40 {
        let want = if i < 2 { "approved" } else { "rejected" };
        assert_eq!(all.iter().find(|p| p.entry_id == format!("seed_{i}")).unwrap().status, want, "seed_{i}");
        assert!(all.iter().any(|p| p.entry_id == format!("added_{i}") && p.status == STATUS_PENDING), "added_{i} was lost");
    }
    assert_eq!(rt_entries(&ws, &home), ["fact number 0", "fact number 1"]);
}

fn rt_entries(ws: &str, home: &str) -> Vec<String> {
    memory(ws, home).entries("agent").unwrap()
}

#[test]
fn the_list_command_says_when_the_queue_cannot_be_used() {
    let top = Top::new("queue-list");
    let ws = top.dir("ws");
    let q = Queue::from_workspace(ws.to_str().unwrap());
    std::fs::create_dir_all(Path::new(&q.path).parent().unwrap()).unwrap();
    std::fs::write(&q.path, "{\"entries\":").unwrap();
    let out: Output = sarina(&top, &["memory-review-list"], &[]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(shown(&out.stdout), "");
    let err = shown(&out.stderr);
    assert!(
        err.starts_with("sarina: cannot use the review queue: ") && err.contains("pending_review.json does not read as a review queue"),
        "{err}"
    );
    assert_eq!(std::fs::read_to_string(&q.path).unwrap(), "{\"entries\":");
}
