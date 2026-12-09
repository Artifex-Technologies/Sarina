//! Stopping speech (labyrinth-sarina-speak-voiced): a stop ends the player and everything it started, removes the sentence
//! files and the loudness file, and a second stop does no harm. The voice service and the player are stand-ins: a socket
//! served by the test and a shell script that sleeps; no sound is made and no audio program is started.

mod support;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::os::unix::process::ExitStatusExt;
use std::time::{Duration, Instant};
use support::{sleep_program, World};

/// A tenth of a second of 16-bit mono sound.
fn wav(path: &str) {
    let samples: Vec<u8> = (0..2205i32).flat_map(|i| (((i % 50) - 25) * 600).clamp(-32000, 32000).to_le_bytes()[..2].to_vec()).collect();
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + samples.len() as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    for v in [
        16u32.to_le_bytes().to_vec(),
        1u16.to_le_bytes().to_vec(),
        1u16.to_le_bytes().to_vec(),
        22050u32.to_le_bytes().to_vec(),
        44100u32.to_le_bytes().to_vec(),
        2u16.to_le_bytes().to_vec(),
        16u16.to_le_bytes().to_vec(),
    ] {
        b.extend_from_slice(&v);
    }
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(samples.len() as u32).to_le_bytes());
    b.extend_from_slice(&samples);
    std::fs::write(path, b).unwrap();
}

/// Waits (up to 10 s) until `done` holds.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !done() {
        assert!(t0.elapsed() < Duration::from_secs(10), "waited 10 s for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A process that has ended: gone, or waiting to be collected.
fn ended(pid: i32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat.rsplit(')').next().is_some_and(|rest| rest.trim_start().starts_with('Z')),
        Err(_) => true,
    }
}

fn pid_in(w: &World, file: &str) -> Option<i32> {
    w.read(file).and_then(|t| t.trim().parse().ok())
}

fn left_in_run(w: &World) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(w.root.join("run/labyrinth-sarina"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != "voiced.sock")
        .collect();
    names.sort();
    names
}

/// A player that starts a program of its own and waits: only a signal to its whole group ends both.
fn player_with_a_child(w: &World) {
    w.stand_in("player", &format!("echo $$ > {0}/player.pid\n{1} 300 &\necho $! > {0}/child.pid\nwait", w.root.display(), sleep_program()));
}

fn speak(w: &World) -> std::process::Child {
    w.command("speak-voiced", &["Hello there. How are you? Good."], &[("LABYRINTH_PLAYER", "<D>/bin/player")]).spawn().unwrap()
}

fn signal(child: &std::process::Child, sig: i32) {
    assert_eq!(unsafe { libc::kill(child.id() as i32, sig) }, 0);
}

#[test]
fn a_stop_ends_the_player_and_what_it_started_and_removes_the_files() {
    let w = World::new("stop");
    player_with_a_child(&w);
    let run = w.path("run/labyrinth-sarina");
    let listener = UnixListener::bind(format!("{run}/voiced.sock")).unwrap();
    let mut client = speak(&w);
    // the service: three sentences sent at once, as it makes them ahead while the first plays
    let (conn, _) = listener.accept().unwrap();
    let mut request = String::new();
    BufReader::new(&conn).read_line(&mut request).unwrap();
    assert!(request.contains("\"speak\""), "{request}");
    for n in 1..=3 {
        let path = format!("{run}/voiced-1-{n}.wav");
        wav(&path);
        (&conn)
            .write_all(format!("{{\"wav\": \"{path}\", \"text\": \"s{n}\", \"pause_before_ms\": 0, \"pause_after_ms\": 0}}\n").as_bytes())
            .unwrap();
    }
    until("the player and its own program", || pid_in(&w, "player.pid").is_some() && pid_in(&w, "child.pid").is_some());
    let (player, its_child) = (pid_in(&w, "player.pid").unwrap(), pid_in(&w, "child.pid").unwrap());
    assert_eq!(left_in_run(&w), ["speech.env", "voiced-1-1.wav", "voiced-1-2.wav", "voiced-1-3.wav"]);

    signal(&client, libc::SIGTERM);
    signal(&client, libc::SIGTERM); // a second stop while the first is handled
    let t0 = Instant::now();
    // at once: a stop that missed the player would wait for it to finish playing
    let status = loop {
        if let Some(status) = client.try_wait().unwrap() {
            break status;
        }
        if t0.elapsed() > Duration::from_secs(10) {
            for pid in [its_child, player, client.id() as i32] {
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
            panic!("the stop did not end the program within 10 s: the player was still playing");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(143), "128 + SIGTERM, after cleaning up ({status:?})");
    // asked to end, the player ended: well before the two seconds after which one that does not is killed
    assert!(t0.elapsed() < Duration::from_millis(1500), "the player was not asked to end: {:?}", t0.elapsed());
    until("the player to end", || ended(player));
    until("the program the player started to end", || ended(its_child));
    assert_eq!(left_in_run(&w), Vec::<String>::new(), "the sentence being played, those waiting and speech.env are gone");
    assert_eq!(w.calls().len(), 1, "the sentences after the stop were not played: {:?}", w.calls());
    // the caller is gone: the service's next sentence is refused, so the service removes that file itself
    until("the service's next line to be refused", || (&conn).write_all(b"{\"wav\": \"x\"}\n").is_err());
}

#[test]
fn a_player_that_ignores_the_stop_is_killed() {
    let w = World::new("stop-ignored");
    // the player and the program it starts both ignore SIGTERM (an ignored signal stays ignored in what a shell starts)
    w.stand_in(
        "player",
        &format!("trap '' TERM\necho $$ > {0}/player.pid\n{1} 300 &\necho $! > {0}/child.pid\nwait", w.root.display(), sleep_program()),
    );
    let run = w.path("run/labyrinth-sarina");
    let listener = UnixListener::bind(format!("{run}/voiced.sock")).unwrap();
    let mut client = speak(&w);
    let (conn, _) = listener.accept().unwrap();
    let path = format!("{run}/voiced-1-1.wav");
    wav(&path);
    (&conn).write_all(format!("{{\"wav\": \"{path}\"}}\n").as_bytes()).unwrap();
    until("the player and its own program", || pid_in(&w, "player.pid").is_some() && pid_in(&w, "child.pid").is_some());
    let (player, its_child) = (pid_in(&w, "player.pid").unwrap(), pid_in(&w, "child.pid").unwrap());

    let t0 = Instant::now();
    signal(&client, libc::SIGTERM);
    std::thread::sleep(Duration::from_millis(1200));
    assert!(!ended(player) && client.try_wait().unwrap().is_none(), "the player ignored the stop and still has its two seconds");
    signal(&client, libc::SIGTERM); // a second stop does not start the two seconds again
    let status = loop {
        if let Some(status) = client.try_wait().unwrap() {
            break status;
        }
        if t0.elapsed() > Duration::from_secs(10) {
            for pid in [its_child, player, client.id() as i32] {
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
            panic!("a player that ignores SIGTERM kept the stopped program waiting");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(143), "{status:?}");
    assert!(t0.elapsed() < Duration::from_millis(3000), "killed two seconds after the first stop, not the second: {:?}", t0.elapsed());
    until("the player to end", || ended(player));
    until("the program the player started to end", || ended(its_child));
    assert_eq!(left_in_run(&w), Vec::<String>::new());
}

#[test]
fn a_stop_while_the_next_sentence_is_still_being_written() {
    let w = World::new("stop-mid-write");
    w.stand_in("player", "exit 0");
    let run = w.path("run/labyrinth-sarina");
    let listener = UnixListener::bind(format!("{run}/voiced.sock")).unwrap();
    let mut client = speak(&w);
    let (conn, _) = listener.accept().unwrap();
    let mut request = String::new();
    BufReader::new(&conn).read_line(&mut request).unwrap();
    // the first sentence is played to its end; the second is half written when the stop comes, its line not yet sent
    let first = format!("{run}/voiced-1-1.wav");
    wav(&first);
    (&conn).write_all(format!("{{\"wav\": \"{first}\"}}\n").as_bytes()).unwrap();
    until("the first sentence to be played and removed", || !std::path::Path::new(&first).exists() && w.calls().len() == 1);
    // the loudness file stays between sentences: the client is waiting for the next one
    assert_eq!(left_in_run(&w), ["speech.env"]);
    let second = format!("{run}/voiced-1-2.wav");
    std::fs::write(&second, b"RIFF").unwrap();
    let t0 = Instant::now();
    signal(&client, libc::SIGTERM);
    let status = client.wait().unwrap();
    assert_eq!(status.code(), Some(143), "{status:?}");
    assert!(t0.elapsed() < Duration::from_secs(5), "the stop ended the wait for the next sentence at once");
    // the service finishes the file and cannot hand it over: it removes it, as sarina-voiced does when a send fails
    wav(&second);
    until("the service's line to be refused", || (&conn).write_all(format!("{{\"wav\": \"{second}\"}}\n").as_bytes()).is_err());
    std::fs::remove_file(&second).unwrap();
    assert_eq!(left_in_run(&w), Vec::<String>::new());
    assert_eq!(w.calls().len(), 1);
}

#[test]
fn the_player_ends_when_the_program_is_killed() {
    let w = World::new("killed");
    w.stand_in("player", &format!("echo $$ > {}/player.pid\nexec {} 300", w.root.display(), sleep_program()));
    let run = w.path("run/labyrinth-sarina");
    let listener = UnixListener::bind(format!("{run}/voiced.sock")).unwrap();
    let mut client = speak(&w);
    let (conn, _) = listener.accept().unwrap();
    let path = format!("{run}/voiced-1-1.wav");
    wav(&path);
    (&conn).write_all(format!("{{\"wav\": \"{path}\"}}\n").as_bytes()).unwrap();
    until("the player", || pid_in(&w, "player.pid").is_some());
    let player = pid_in(&w, "player.pid").unwrap();
    signal(&client, libc::SIGKILL);
    assert_eq!(client.wait().unwrap().signal(), Some(libc::SIGKILL));
    // no handler ran: the kernel tells the player that the program that started it is gone
    until("the player to end", || ended(player));
}

#[test]
fn speech_that_is_not_stopped_ends_as_before() {
    let w = World::new("not-stopped");
    w.stand_in("player", "exit 0");
    let run = w.path("run/labyrinth-sarina");
    let listener = UnixListener::bind(format!("{run}/voiced.sock")).unwrap();
    let mut client = speak(&w);
    let (conn, _) = listener.accept().unwrap();
    for n in 1..=2 {
        let path = format!("{run}/voiced-1-{n}.wav");
        wav(&path);
        (&conn).write_all(format!("{{\"wav\": \"{path}\"}}\n").as_bytes()).unwrap();
    }
    (&conn).write_all(b"{\"done\": true}\n").unwrap();
    assert_eq!(client.wait().unwrap().code(), Some(0));
    assert_eq!(w.calls().len(), 2);
    assert_eq!(left_in_run(&w), Vec::<String>::new());
}
