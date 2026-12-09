//! Guidance discovery keeps to the folder a file was found in: a CLAUDE.md or a rules file that is a link out of the
//! workspace (to a file beside it, to a key, to /proc/self/environ, through a linked rules folder or a chain of links)
//! is not read into the prompt; a link that stays inside is, and so is the operator's own global file as a link. A
//! file in a folder above the workspace is read only when its owner is this user or root.

mod common;

use std::os::unix::fs::{symlink, PermissionsExt};

use common::Top;
use sarina::agent::prompt::{ancestor_guidance_owner_ok, ancestor_links_owner_ok, discover_guidance};

const SECRET: &str = "OUTSIDE-SECRET-TEXT";

/// A workspace `ws` beside a folder `outside` that holds what no guidance file may bring in.
fn made_up(name: &str) -> Top {
    let top = Top::new(name);
    top.dir("ws/.claude/rules");
    top.write("outside.txt", SECRET);
    top.write("outside/id_ed25519", format!("{SECRET} key"));
    top.write("outside/rules/planted.md", format!("{SECRET} rule"));
    top
}

fn found(top: &Top) -> String {
    discover_guidance(&top.s("ws"), &[], "")
}

#[test]
fn a_link_out_of_the_workspace_is_not_read() {
    let top = made_up("guidance-out");
    symlink("../outside.txt", top.0.join("ws/CLAUDE.md")).unwrap();
    symlink("../../../outside/id_ed25519", top.0.join("ws/.claude/rules/a.md")).unwrap();
    symlink(top.s("outside.txt"), top.0.join("ws/CLAUDE.local.md")).unwrap();
    assert_eq!(found(&top), "", "a link out of the workspace was read as guidance");
    // the same folder with a file of its own: only that one
    top.write("ws/.claude/CLAUDE.md", "the workspace's own");
    let got = found(&top);
    assert!(got.contains("the workspace's own") && !got.contains(SECRET), "{got}");
}

#[test]
fn a_linked_rules_folder_is_not_read() {
    let top = made_up("guidance-folder");
    std::fs::remove_dir(top.0.join("ws/.claude/rules")).unwrap();
    symlink("../../outside/rules", top.0.join("ws/.claude/rules")).unwrap();
    assert_eq!(found(&top), "", "a rules folder that is a link out of the workspace was read");
    // and a whole .claude that is one
    let top = made_up("guidance-folder2");
    std::fs::remove_dir_all(top.0.join("ws/.claude")).unwrap();
    top.write("outside/dot/CLAUDE.md", SECRET);
    top.write("outside/dot/rules/r.md", SECRET);
    symlink("../outside/dot", top.0.join("ws/.claude")).unwrap();
    assert_eq!(found(&top), "");
}

#[test]
fn a_chain_of_links_is_followed_to_its_end() {
    let top = made_up("guidance-chain");
    // inside, inside, out
    symlink("hop1", top.0.join("ws/CLAUDE.md")).unwrap();
    symlink(".claude/hop2", top.0.join("ws/hop1")).unwrap();
    symlink("../../outside.txt", top.0.join("ws/.claude/hop2")).unwrap();
    assert_eq!(found(&top), "", "a chain of links that ends outside was read");
    // out and back in again: where it ends is what counts
    top.write("ws/docs/real.md", "ends inside");
    symlink("../outside/back", top.0.join("ws/CLAUDE.local.md")).unwrap();
    symlink("../ws/docs/real.md", top.0.join("outside/back")).unwrap();
    let got = found(&top);
    assert!(got.contains("ends inside") && !got.contains(SECRET), "{got}");
    // a link to itself, and one to nothing
    symlink("loop.md", top.0.join("ws/.claude/rules/loop.md")).unwrap();
    symlink("gone.md", top.0.join("ws/.claude/rules/dangling.md")).unwrap();
    assert_eq!(found(&top), got);
}

#[test]
fn the_process_environment_is_not_read() {
    let top = made_up("guidance-proc");
    symlink("/proc/self/environ", top.0.join("ws/CLAUDE.md")).unwrap();
    symlink("/proc/self/environ", top.0.join("ws/.claude/rules/env.md")).unwrap();
    assert_eq!(found(&top), "");
}

#[test]
fn a_link_that_stays_inside_is_read() {
    let top = made_up("guidance-inside");
    top.write("ws/AGENTS.md", "from AGENTS.md");
    symlink("AGENTS.md", top.0.join("ws/CLAUDE.md")).unwrap();
    top.write("ws/docs/style.md", "from docs/style.md");
    symlink("../../docs/style.md", top.0.join("ws/.claude/rules/style.md")).unwrap();
    // a rules folder that is a link to a folder of the workspace
    let top2 = made_up("guidance-inside2");
    std::fs::remove_dir(top2.0.join("ws/.claude/rules")).unwrap();
    top2.write("ws/shared-rules/one.md", "from shared-rules");
    symlink("../shared-rules", top2.0.join("ws/.claude/rules")).unwrap();
    let got = found(&top);
    assert!(got.contains("from AGENTS.md") && got.contains("from docs/style.md"), "{got}");
    // named as it was found, not as it resolved
    assert!(got.contains(&format!("## {}\nfrom AGENTS.md", top.s("ws/CLAUDE.md"))), "{got}");
    assert!(found(&top2).contains("from shared-rules"));
}

#[test]
fn a_link_inside_to_a_credentials_file_is_not_read() {
    let top = made_up("guidance-secret");
    top.write("ws/.env", format!("TOKEN={SECRET}"));
    top.write("ws/deploy/server.pem", SECRET);
    symlink("../../.env", top.0.join("ws/.claude/rules/env.md")).unwrap();
    symlink("deploy/server.pem", top.0.join("ws/CLAUDE.md")).unwrap();
    // a hard link to a credentials file beside it, reached through a link
    top.write("ws/keys/id_rsa", SECRET);
    std::fs::hard_link(top.0.join("ws/keys/id_rsa"), top.0.join("ws/keys/notes.md")).unwrap();
    symlink("keys/notes.md", top.0.join("ws/CLAUDE.local.md")).unwrap();
    assert_eq!(found(&top), "");
}

#[test]
fn the_global_file_may_be_a_link() {
    let top = made_up("guidance-global");
    top.write("dotfiles/claude.md", "the operator's own");
    top.dir("home/.claude");
    symlink("../../dotfiles/claude.md", top.0.join("home/.claude/CLAUDE.md")).unwrap();
    let got = discover_guidance(&top.s("ws"), &[], &top.s("home"));
    assert!(got.contains("the operator's own"), "{got}");
}

#[test]
fn the_size_bound_holds_through_a_link() {
    let top = made_up("guidance-size");
    top.write("ws/docs/long.md", "é".repeat(40_010));
    symlink("docs/long.md", top.0.join("ws/CLAUDE.md")).unwrap();
    let got = found(&top);
    assert_eq!(got.matches('é').count(), 40_000);
    assert!(got.ends_with("\n[file truncated at 40000 characters]"), "the end: {:?}", &got[got.len() - 60..]);
    // and no more than the first MiB is read at all: text only after it is none
    let mut late = vec![b' '; 1 << 20];
    late.extend_from_slice(b"past the first MiB");
    top.write("ws/CLAUDE.local.md", late);
    assert!(!found(&top).contains("past the first MiB"));
}

#[test]
fn a_file_above_the_workspace_needs_a_trusted_owner() {
    // another account's file, and one everyone can write, are not the operator's guidance
    let me = 1000;
    assert!(ancestor_guidance_owner_ok(me, 0o100644, me));
    assert!(ancestor_guidance_owner_ok(0, 0o100644, me));
    assert!(ancestor_guidance_owner_ok(me, 0o100664, me), "a group-writable file (umask 002) is still the user's");
    assert!(!ancestor_guidance_owner_ok(1001, 0o100644, me));
    assert!(!ancestor_guidance_owner_ok(me, 0o100666, me));
    assert!(!ancestor_guidance_owner_ok(0, 0o100646, me));
    // on a real tree: the folder above the workspace
    let top = made_up("guidance-above");
    let above = top.write("CLAUDE.md", "from above");
    top.write("ws/CLAUDE.md", "the workspace's");
    let got = found(&top);
    assert!(got.contains("from above") && got.contains("the workspace's"), "{got}");
    std::fs::set_permissions(&above, std::fs::Permissions::from_mode(0o666)).unwrap();
    let got = found(&top);
    assert!(!got.contains("from above") && got.contains("the workspace's"), "{got}");
    // a link above the workspace keeps to its own folder too
    std::fs::remove_file(&above).unwrap();
    top.write("elsewhere/x.md", "from elsewhere");
    symlink("elsewhere/x.md", &above).unwrap();
    assert!(found(&top).contains("from elsewhere"));
    std::fs::remove_file(&above).unwrap();
    symlink("/proc/self/environ", &above).unwrap();
    assert!(!found(&top).contains('='));
}

#[test]
fn a_link_above_the_workspace_needs_a_trusted_owner_too() {
    // in a folder others can write, another account's link names a file of the operator's CLAUDE.md: the file at its
    // end is the operator's, the link is not
    let top = made_up("guidance-above-link");
    top.write("elsewhere/x.md", "a file of the operator's with someone else's words in it");
    top.dir(".claude/rules");
    symlink("elsewhere/x.md", top.0.join("CLAUDE.md")).unwrap();
    symlink("../../elsewhere/x.md", top.0.join(".claude/rules/r.md")).unwrap();
    symlink("elsewhere", top.0.join("linked")).unwrap();
    top.write("plain.md", "no link");
    // SAFETY: geteuid has no arguments and cannot fail.
    let me = unsafe { libc::geteuid() };
    let dir = top.0.to_str().unwrap().as_bytes();
    for rel in ["CLAUDE.md", ".claude/rules/r.md", "linked/x.md", "plain.md", "elsewhere/x.md"] {
        assert!(ancestor_links_owner_ok(dir, rel.as_bytes(), me), "{rel}: my own link");
    }
    // seen as another account sees them (the links are not that account's, and not root's, unless root runs this)
    let other = me + 1;
    for rel in ["CLAUDE.md", ".claude/rules/r.md", "linked/x.md"] {
        assert_eq!(ancestor_links_owner_ok(dir, rel.as_bytes(), other), me == 0, "{rel}: another account's link");
    }
    assert!(
        ancestor_links_owner_ok(dir, b"plain.md", other) && ancestor_links_owner_ok(dir, b"elsewhere/x.md", other),
        "no link on the way"
    );
    assert!(!ancestor_links_owner_ok(dir, b"gone.md", me));
    // and on the real tree the operator's own links above the workspace are still read
    let got = found(&top);
    assert_eq!(got.matches("someone else's words").count(), 1, "{got}");
}

#[test]
fn a_second_name_of_a_credentials_file_is_not_read() {
    // no link at all: CLAUDE.md is the key itself under another name (a hard link beside it)
    let top = made_up("guidance-hard-link");
    top.write("ws/id_ed25519", format!("{SECRET} key"));
    std::fs::hard_link(top.0.join("ws/id_ed25519"), top.0.join("ws/CLAUDE.md")).unwrap();
    top.write("ws/CLAUDE.local.md", "the workspace's own");
    let got = found(&top);
    assert!(!got.contains(SECRET) && got.contains("the workspace's own"), "{got}");
}

#[test]
fn a_pipe_in_place_of_a_guidance_file_does_not_stop_the_prompt() {
    let top = made_up("guidance-pipe");
    top.dir("home/.claude");
    for p in ["ws/CLAUDE.md", "ws/.claude/CLAUDE.md", "ws/.claude/rules/a.md", "home/.claude/CLAUDE.md"] {
        let c = std::ffi::CString::new(top.s(p)).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0, "{p}");
    }
    top.write("ws/CLAUDE.local.md", "the workspace's own");
    let (tx, rx) = std::sync::mpsc::channel();
    let (ws, home) = (top.s("ws"), top.s("home"));
    std::thread::spawn(move || tx.send(discover_guidance(&ws, &[], &home)));
    let got = rx.recv_timeout(std::time::Duration::from_secs(20)).expect("the prompt waits on a pipe nobody writes to");
    assert!(got.contains("the workspace's own") && !got.contains("/ws/CLAUDE.md\n") && !got.contains("rules/a.md"), "{got}");
}

#[test]
fn a_workspace_reached_through_a_link_keeps_its_guidance_and_its_bounds() {
    let top = made_up("guidance-linked-root");
    top.write("ws/CLAUDE.md", "the workspace's own");
    top.dir("ws/sub/deep");
    symlink("ws", top.0.join("by-link")).unwrap();
    symlink("../outside.txt", top.0.join("ws/CLAUDE.local.md")).unwrap();
    // through a link to a folder inside, then up and out
    symlink("sub/deep", top.0.join("ws/d")).unwrap();
    symlink("../../d/../../../outside.txt", top.0.join("ws/.claude/rules/x.md")).unwrap();
    for got in [discover_guidance(&top.s("by-link"), &[], ""), discover_guidance(&top.s("nowhere"), &[top.s("by-link")], "")] {
        assert!(got.contains("the workspace's own") && !got.contains(SECRET), "{got}");
    }
}

#[test]
fn a_refused_name_does_not_take_the_file_from_its_own_folder() {
    // above the workspace, a link to the workspace's own CLAUDE.md, refused there (everyone can write the file, and
    // above the workspace that is not the operator's guidance): the workspace still reads its own file
    let top = made_up("guidance-refused-first");
    let own = top.write("ws/CLAUDE.md", "the workspace's own");
    std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o666)).unwrap();
    symlink("ws/CLAUDE.md", top.0.join("CLAUDE.md")).unwrap();
    let got = found(&top);
    assert!(got.contains(&format!("## {}\nthe workspace's own", top.s("ws/CLAUDE.md"))), "{got}");
    assert!(!got.contains(&format!("## {}\n", top.s("CLAUDE.md"))), "{got}");
    // and a file that was read is still read once, under the first name it was found by
    std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o644)).unwrap();
    let got = found(&top);
    assert_eq!(got.matches("the workspace's own").count(), 1, "{got}");
    assert!(got.contains(&format!("## {}\n", top.s("CLAUDE.md"))), "{got}");
}
