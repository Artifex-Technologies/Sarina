//! What the programs keep in `$XDG_RUNTIME_DIR/labyrinth-sarina` for the session (the route and embedding caches, the
//! timing log, the loudness of the sentence that is played): it is written only when that folder is this account's own,
//! and never through a link, whether the folder is one or the file. The question is answered all the same.

mod support;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use support::World;

const RUN: &str = "run/labyrinth-sarina";
const TALK: [&str; 2] = ["--voice", "does my cat like tea do you think"];

/// Where a file of the run folder leads in each of the worlds below.
fn elsewhere(w: &World) -> PathBuf {
    w.root.join("elsewhere")
}

/// Two made-up computers: in one the run folder is a link to `elsewhere`, in the other `name` in it is a link to
/// `elsewhere/NAME`, which holds something already.
fn linked(name: &str) -> [World; 2] {
    let (folder, file) = (World::new(&format!("{name}-folder")), World::new(&format!("{name}-file")));
    for w in [&folder, &file] {
        std::fs::create_dir(elsewhere(w)).unwrap();
    }
    std::fs::remove_dir(folder.root.join(RUN)).unwrap();
    symlink(elsewhere(&folder), folder.root.join(RUN)).unwrap();
    std::fs::write(elsewhere(&file).join(name), KEPT).unwrap();
    symlink(elsewhere(&file).join(name), file.root.join(RUN).join(name)).unwrap();
    [folder, file]
}

const KEPT: &str = "someone else's\n";

/// Nothing was written through the link of either.
fn untouched(name: &str, [folder, file]: &[World; 2]) {
    let left: Vec<_> = std::fs::read_dir(elsewhere(folder)).unwrap().flatten().map(|e| e.file_name()).filter(|n| n == name).collect();
    assert!(left.is_empty(), "{name} was written through the linked folder");
    assert_eq!(std::fs::read_to_string(elsewhere(file).join(name)).unwrap(), KEPT, "{name} was written through its link");
}

fn answering(w: &World) {
    w.sarina("route) printf 'chat\\n' ;;\nchat) printf 'Pixel is fine.\\n' ;;");
}

#[test]
fn the_route_cache_is_not_written_through_a_link() {
    let worlds = linked("route-cache.json");
    for w in &worlds {
        answering(w);
        assert_eq!(w.ask(&TALK, &[]), (0, "Pixel is fine.\n".to_string()));
    }
    untouched("route-cache.json", &worlds);
    // a link under its name gives way to a cache of its own
    let own = std::fs::symlink_metadata(worlds[1].root.join(RUN).join("route-cache.json")).unwrap();
    assert!(own.is_file());
    assert_eq!(worlds[1].read("run/labyrinth-sarina/route-cache.json").unwrap(), r#"{"does my cat like tea do you think": ["chat"]}"#);
}

/// Answers every request for embeddings with the same vector for each of its texts.
fn embeddings() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/api/embed", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let mut r = BufReader::new(&conn);
            let (mut line, mut len) = (String::new(), 0);
            while r.read_line(&mut line).unwrap_or(0) > 2 {
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    len = n.trim().parse().unwrap_or(0);
                }
                line.clear();
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let texts = match sarina_voice::json::loads_bytes(&body).ok().and_then(|v| v.get("input").cloned()) {
                Some(sarina_voice::json::Value::Arr(a)) => a.len(),
                _ => 0,
            };
            let data = format!(r#"{{"embeddings": [{}]}}"#, vec!["[0.5, 0.25]"; texts].join(", "));
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", data.len());
            let _ = (&conn).write_all((head + &data).as_bytes());
        }
    });
    url
}

#[test]
fn the_embedding_cache_is_not_written_through_a_link() {
    let worlds = linked("embed-cache.json");
    let url = embeddings();
    for w in &worlds {
        answering(w);
        w.write(
            "vault/Entities/About Sam.md",
            "# About Sam\n\n## Observations\n\n- Sam has a cat named Pixel — seen 3×, last 2026-10-01.\n",
        );
        let env = [("SARINA_VAULT", "<D>/vault"), ("SARINA_OWNER_NAME", "Sam"), ("LABYRINTH_TONE", "0"), ("SARINA_EMBED_URL", &*url)];
        assert_eq!(w.ask(&TALK, &env), (0, "Pixel is fine.\n".to_string()));
    }
    untouched("embed-cache.json", &worlds);
    assert!(worlds[1].read("run/labyrinth-sarina/embed-cache.json").unwrap().contains("[0.5, 0.25]"));
}

#[test]
fn the_timing_log_is_not_written_through_a_link() {
    let worlds = linked("timing.log");
    for w in &worlds {
        answering(w);
        assert_eq!(w.ask(&TALK, &[("LABYRINTH_VOICE_TIMING", "1")]), (0, "Pixel is fine.\n".to_string()));
    }
    untouched("timing.log", &worlds);
    // in a folder of its own it is
    let w = World::new("timing-own");
    answering(&w);
    w.ask(&TALK, &[("LABYRINTH_VOICE_TIMING", "1")]);
    assert!(w.read("run/labyrinth-sarina/timing.log").unwrap().contains(" done="));
}

/// A tenth of a second of 16-bit mono sound.
fn wav() -> Vec<u8> {
    let sound = vec![1u8; 4410];
    let mut b = b"RIFF".to_vec();
    b.extend((36 + sound.len() as u32).to_le_bytes());
    b.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x22\x56\0\0\x44\xac\0\0\x02\0\x10\0data");
    b.extend((sound.len() as u32).to_le_bytes());
    b.extend(sound);
    b
}

/// Speaks one sentence that a stand-in for the voice service made: how the program ended.
fn speak(w: &World) -> Option<i32> {
    let listener = UnixListener::bind(w.path("voiced.sock")).unwrap();
    let sentence = w.path("run/labyrinth-sarina/voiced-1-1.wav");
    std::fs::write(&sentence, wav()).unwrap();
    std::thread::spawn(move || {
        let (conn, _) = listener.accept().unwrap();
        let _ = BufReader::new(&conn).read_line(&mut String::new());
        let _ = (&conn).write_all(format!("{{\"wav\": \"{sentence}\"}}\n{{\"done\": true}}\n").as_bytes());
    });
    w.stand_in("player", &format!("read -r start < {0}/speech.env && echo played > {1}", w.path(RUN), w.path("played")));
    let env = [("LABYRINTH_PLAYER", "<D>/bin/player"), ("LABYRINTH_VOICED_SOCKET", "<D>/voiced.sock")];
    w.command("speak-voiced", &["Hello there."], &env).status().unwrap().code()
}

#[test]
fn the_loudness_of_a_sentence_is_not_written_through_a_link() {
    let worlds = linked("speech.env");
    // no folder of its own to write in: as without the service, and the caller's other voice speaks
    assert_eq!(speak(&worlds[0]), Some(1));
    assert_eq!(speak(&worlds[1]), Some(0));
    assert_eq!(worlds[1].read("played").unwrap(), "played\n", "the loudness was there while the sentence was played");
    untouched("speech.env", &worlds);
    assert!(std::fs::symlink_metadata(worlds[1].root.join(RUN).join("speech.env")).is_err(), "removed after the last sentence");
}
