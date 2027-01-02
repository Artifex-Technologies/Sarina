//! Whole spoken turns of labyrinth-ask-sarina with a stand-in `sarina` (tests/support): what the port does on purpose where
//! the Python original did otherwise, so none of this can be compared with a recording of the original. No model, no vault
//! but a made-up one, no sound; a plain `cargo test` runs them.

mod support;

use std::io::{Read, Write};
use support::{quoted, sleep_program, World};

/// The question `sarina chat` (or `resume`) was handed: its last argument.
fn asked(w: &World, sub: &str) -> String {
    let calls = w.sarina_calls(sub);
    assert_eq!(calls.len(), 1, "one `sarina {sub}`: {:?}", w.calls());
    calls[0].last().unwrap().clone()
}

fn chat_answers(reply: &str) -> String {
    format!("chat|resume) printf '%s' {} ;;", quoted(reply))
}

#[test]
fn a_sentence_in_the_think_block_and_in_the_answer_is_spoken_once_and_nothing_else_of_the_block() {
    let w = World::new("think");
    std::fs::create_dir_all(w.root.join("vault")).unwrap();
    let reply = "<think>The user asks about the disk. It is fine. I should mention the 80 percent and keep my secret plan \
                 short.</think>It is fine. You have used 80 percent.";
    w.sarina(&format!("route) printf 'chat\\n' ;;\n{}", chat_answers(reply)));
    let (code, out) = w.ask(
        &["--voice", "--conversation", "t1", "tell me how my disk is doing"],
        &[("SARINA_VAULT", "<D>/vault"), ("LABYRINTH_VOICE_THINK", "on")],
    );
    assert_eq!((code, out.as_str()), (0, "It is fine.\nYou have used 80 percent.\n"));
    // and nothing of the reasoning is kept: not in the conversation's last turn, not in the talk log
    let last = w.read("run/labyrinth-sarina/conv-t1.session.last").expect("the turn was kept");
    assert_eq!(last, "tell me how my disk is doing\nIt is fine.\nYou have used 80 percent.");
    let talks = std::fs::read_dir(w.root.join("vault/Talks")).expect("the talk was logged").flatten().next().unwrap().path();
    let talks = std::fs::read_to_string(talks).unwrap();
    assert!(talks.contains("I said: It is fine. You have used 80 percent."), "{talks}");
    assert!(!talks.contains("secret") && !talks.contains("think"), "{talks}");
}

#[test]
fn an_answer_that_is_not_streamed_keeps_its_reasoning_hidden_too() {
    // not streamed: LABYRINTH_VOICE_STREAM=0, and every request for a joke
    for (reply, want) in [
        ("<think>The secret plan. It is fine.</think>It is fine. You have used 80 percent.", "It is fine. You have used 80 percent.\n"),
        ("<think>a <think>b</think> c. Secret here. </think> It is fine.", "It is fine.\n"),
        ("<Think>The secret plan.</think>It is fine.", "It is fine.\n"),
        // the model ran out of tokens while it was thinking: nothing of it is said
        ("It is fine. <think>The secret plan. It is", "It is fine.\n"),
        ("<think>The secret plan. It is", "\n"),
        // the chat template opened the block: the reasoning comes without its opening tag
        ("The secret plan. It is full. More.</think>\n\nIt is fine.", "It is fine.\n"),
    ] {
        let w = World::new("think-whole");
        w.sarina(&format!("route) printf 'disk\\n' ;;\n{}", chat_answers(reply)));
        let (code, out) =
            w.ask(&["--voice", "tell me how my disk is doing"], &[("LABYRINTH_VOICE_STREAM", "0"), ("LABYRINTH_VOICE_THINK", "on")]);
        assert_eq!((code, out.as_str()), (0, want), "{reply}");
    }
}

#[test]
fn nothing_is_spoken_after_the_sentence_that_hits_the_limit() {
    let w = World::new("limit");
    let first = format!("First{}.", " word".repeat(33));
    let second = format!("Second{}.", " word".repeat(34));
    let reply = format!("{first} {second} Unplug the drive and wait{}. Then format it.", " wait".repeat(8));
    w.sarina(&format!("route) printf 'disk\\n' ;;\n{}", chat_answers(&reply)));
    let (code, out) = w.ask(&["--voice", "how do I format the drive"], &[]);
    assert_eq!((code, out), (0, format!("{first}\n{second}\n")));
}

#[test]
fn a_question_that_starts_with_a_dash_reaches_sarina_as_the_prompt() {
    let w = World::new("dash");
    std::fs::create_dir_all(w.root.join("vault/Guides")).unwrap();
    w.sarina(&format!("route) printf 'services\\n' ;;\n{}", chat_answers("It is ten past nine.")));
    let (code, out) = w.ask(&["--voice", "- what time is it"], &[("SARINA_VAULT", "<D>/vault")]);
    assert_eq!((code, out.as_str()), (0, "It is ten past nine.\n"));
    let chat = &w.sarina_calls("chat")[0];
    // sarina chat FLAGS -- QUESTION: after the "--" the core reads nothing as a flag (flagx::parse), so the question is the
    // prompt whatever it starts with; before it stand only flags and their values
    let end = chat.len() - 2;
    assert_eq!(&chat[end..], ["--", "- what time is it /no_think"], "{chat:?}");
    assert_eq!(chat.iter().filter(|a| *a == "--").count(), 1, "{chat:?}");
    assert_eq!(chat[end - 1], "-stream", "the stream flag is a flag: {chat:?}");
    assert_eq!(&chat[..4], ["--cwd", w.path("work").as_str(), "--session-dir", w.path("sessions").as_str()]);
    // the guide lookup is given the words the same way
    assert_eq!(w.sarina_calls("vault-search"), [["--path", w.path("vault").as_str(), "--", "- what time is it"]]);
}

#[test]
fn a_typed_question_that_is_a_flag_is_a_question() {
    let w = World::new("flag");
    w.sarina("chat) printf 'A flag of mine.\\n' ;;");
    let (code, _) = w.ask(&["--", "--allow-shell"], &[]);
    assert_eq!(code, 0);
    let chat = &w.sarina_calls("chat")[0];
    assert_eq!(chat[..], ["--cwd", w.path("work").as_str(), "--session-dir", w.path("sessions").as_str(), "--", "--allow-shell"]);
}

#[test]
fn a_resumed_turn_ends_its_flags_before_the_session() {
    let w = World::new("resume");
    w.write("run/labyrinth-sarina/conv-c1.session", "abc123");
    w.sarina(&format!("route) printf 'network\\n' ;;\n{}", chat_answers("Still up.")));
    let (code, out) = w.ask(&["--voice", "--conversation", "c1", "- and the internet connection now"], &[]);
    assert_eq!((code, out.as_str()), (0, "Still up.\n"));
    let resume = &w.sarina_calls("resume")[0];
    assert_eq!(&resume[resume.len() - 4..], ["-stream", "--", "abc123", "- and the internet connection now /no_think"], "{resume:?}");
}

#[test]
fn an_echo_of_sarinas_own_voice_looks_nothing_up_and_writes_no_note() {
    let w = World::new("echo");
    std::fs::create_dir_all(w.root.join("vault/Entities")).unwrap();
    w.write("run/labyrinth-sarina/conv-e1.session", "abc123");
    w.write("run/labyrinth-sarina/conv-e1.session.last", "name the router\nHa, that's funny, you named the router Bob again.");
    w.sarina(&format!("route) printf 'chat\\n' ;;\n{}", chat_answers("Should never be asked.")));
    w.stand_in("sarina-tone", "printf 'calm\\n'");
    let env = [("SARINA_VAULT", "<D>/vault")];
    // the microphone heard Sarina's last answer: the words match a laugh ("that's funny"), and nobody laughed
    let (code, out) = w.ask(&["--voice", "--conversation", "e1", "that's funny you named the router bob again"], &env);
    // Yggdrasil's panel listens once more in a conversation when an answer starts with "I did not catch"
    assert_eq!((code, out.as_str()), (3, "I did not catch that: it sounded like my own voice.\n"));
    assert_eq!(w.calls(), Vec::<Vec<String>>::new(), "nothing is started for an echo");
    assert!(!w.root.join("vault/Entities/Inside jokes.md").exists(), "an echo is no laugh");
    assert!(!w.root.join("run/labyrinth-sarina/route-cache.json").exists());

    // a laugh that is no echo still makes the inside joke
    let (code, out) = w.ask(&["--voice", "--conversation", "e1", "haha okay that was a good one"], &env);
    assert_eq!((code, out.as_str()), (0, "Should never be asked.\n"));
    let jokes = w.read("vault/Entities/Inside jokes.md").expect("the laugh was noted");
    assert!(jokes.contains("they laughed when I said \"Ha, that's funny, you named the router Bob again.\""), "{jokes}");
}

#[test]
fn the_tone_is_kept_when_the_vault_lookups_take_longer_than_its_time_limit() {
    let w = World::new("tone-slow-lookups");
    std::fs::create_dir_all(w.root.join("vault")).unwrap();
    // the tone program answers at once; the recall lookup takes 6 s, longer than the tone's 5 s limit
    w.stand_in("sarina-tone", "printf 'calm, a little tired\\n'");
    w.sarina(&format!("route) printf 'chat\\n' ;;\nvault-search) {} 6 ;;\n{}", sleep_program(), chat_answers("Nice to hear you.")));
    let (code, out) = w.ask(&["--voice", "good evening to you my friend"], &[("SARINA_VAULT", "<D>/vault")]);
    assert_eq!((code, out.as_str()), (0, "Nice to hear you.\n"));
    let q = asked(&w, "chat");
    assert!(q.contains("How they have sounded lately") && q.contains("calm, a little tired"), "{q}");
}

#[test]
fn a_tone_program_that_hangs_is_given_up_after_its_time_limit() {
    let w = World::new("tone-hangs");
    w.stand_in("sarina-tone", &format!("exec {} 60", sleep_program()));
    w.sarina(&format!("route) printf 'chat\\n' ;;\n{}", chat_answers("Nice to hear you.")));
    let t0 = std::time::Instant::now();
    let (code, out) = w.ask(&["--voice", "good evening to you my friend"], &[]);
    let took = t0.elapsed().as_secs_f64();
    assert_eq!((code, out.as_str()), (0, "Nice to hear you.\n"));
    assert!((4.5..30.0).contains(&took), "the tone's limit is 5 s from its start: the turn took {took:.1} s");
    assert!(!asked(&w, "chat").contains("How they have sounded lately"));
}

const ABOUT: &str = "# About Sam\n\n## Observations\n\n\
- Sam likes tea — seen 1×, last 2026-02-30.\n\
- Sam has a cat named Pixel — seen 3×, last 2026-10-01.\n\
- Sam collects cat stamps — seen 2×, last 2026-13-45.\n";

fn with_about(name: &str) -> World {
    let w = World::new(name);
    w.write("vault/Entities/About Sam.md", ABOUT);
    w.sarina(&format!("route) printf 'chat\\n' ;;\n{}", chat_answers("Pixel is fine.")));
    w
}

const TALK: [&str; 2] = ["--voice", "does my cat like tea do you think"];
const SAM: [(&str, &str); 3] = [("SARINA_VAULT", "<D>/vault"), ("SARINA_OWNER_NAME", "Sam"), ("LABYRINTH_TONE", "0")];

#[test]
fn an_observation_with_a_date_that_is_none_does_not_end_the_turn() {
    let w = with_about("bad-date");
    let (code, out) = w.ask(&TALK, &SAM);
    assert_eq!((code, out.as_str()), (0, "Pixel is fine.\n"), "the Python ended the turn here (ValueError)");
    let q = asked(&w, "chat");
    assert!(q.contains("- Sam has a cat named Pixel"), "{q}");
    assert!(q.contains("- Sam collects cat stamps"), "seen twice: kept whatever its date ({q})");
    assert!(!q.contains("likes tea"), "seen once, on a day that is none: not recent, so left out ({q})");
}

#[test]
fn a_route_cache_that_is_not_an_object_is_replaced() {
    for (i, damaged) in ["[]", "\"x\"", "null", "7", "[\"good evening to you my friend\"]"].into_iter().enumerate() {
        let w = World::new(&format!("route-cache-{i}"));
        w.write("run/labyrinth-sarina/route-cache.json", damaged);
        w.sarina(&format!("route) printf 'chat\\n' ;;\n{}", chat_answers("Nice to hear you.")));
        let (code, out) = w.ask(&["--voice", "good evening to you my friend"], &[]);
        assert_eq!((code, out.as_str()), (0, "Nice to hear you.\n"), "a cache holding {damaged}");
        assert_eq!(w.read("run/labyrinth-sarina/route-cache.json").unwrap(), r#"{"good evening to you my friend": ["chat"]}"#);
    }
}

#[test]
fn a_cached_route_that_is_no_list_of_topics_is_asked_again() {
    for entry in ["\"chat\"", "{\"chat\": 1}", "[1, 2]", "null"] {
        let w = World::new("route-entry");
        w.write("run/labyrinth-sarina/route-cache.json", &format!("{{\"good evening to you my friend\": {entry}}}"));
        w.sarina(&format!("route) printf 'chat\\n' ;;\n{}", chat_answers("Nice to hear you.")));
        let (code, _) = w.ask(&["--voice", "good evening to you my friend"], &[]);
        assert_eq!(code, 0);
        assert_eq!(w.sarina_calls("route").len(), 1, "an entry {entry} is no answer");
        assert_eq!(w.read("run/labyrinth-sarina/route-cache.json").unwrap(), r#"{"good evening to you my friend": ["chat"]}"#);
    }
}

/// A stand-in for the embedding server on a free loopback port: answers every request with what `answer` makes of the
/// number of texts asked for. Returns its address.
fn embedding_server(answer: fn(usize) -> String) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/api/embed", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            let body = loop {
                let Ok(n) = conn.read(&mut buf) else { break None };
                if n == 0 {
                    break None;
                }
                req.extend_from_slice(&buf[..n]);
                let Some(head) = req.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                let text = String::from_utf8_lossy(&req[..head]).to_lowercase();
                let len: usize =
                    text.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                if req.len() >= head + 4 + len {
                    break Some(req[head + 4..head + 4 + len].to_vec());
                }
            };
            let Some(body) = body else { continue };
            let texts = match sarina_voice::json::loads_bytes(&body).ok().and_then(|v| v.get("input").cloned()) {
                Some(sarina_voice::json::Value::Arr(a)) => a.len(),
                _ => 0,
            };
            let data = answer(texts);
            let _ = conn.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",
                    data.len()
                )
                .as_bytes(),
            );
        }
    });
    url
}

#[test]
fn embeddings_that_are_missing_or_no_vectors_leave_the_shared_words() {
    type Answer = fn(usize) -> String;
    let answers: [(&str, Answer); 4] = [
        ("one vector for every request", |_| r#"{"embeddings": [[1.0, 0.0]]}"#.to_string()),
        ("null in place of each vector", |n| format!(r#"{{"embeddings": [{}]}}"#, vec!["null"; n].join(", "))),
        ("texts in place of numbers", |n| format!(r#"{{"embeddings": [{}]}}"#, vec![r#"["a", "b"]"#; n].join(", "))),
        ("vectors of nothing but zero", |n| format!(r#"{{"embeddings": [{}]}}"#, vec!["[0, 0]"; n].join(", "))),
    ];
    for (i, (what, answer)) in answers.into_iter().enumerate() {
        let w = with_about(&format!("embed-{i}"));
        let url = embedding_server(answer);
        let mut env = SAM.to_vec();
        env.push(("SARINA_EMBED_URL", &url));
        let (code, out) = w.ask(&TALK, &env);
        assert_eq!((code, out.as_str()), (0, "Pixel is fine.\n"), "{what}");
        let q = asked(&w, "chat");
        assert!(q.contains("- Sam has a cat named Pixel") && q.contains("- Sam collects cat stamps"), "{what}: {q}");
    }
}

#[test]
fn an_embedding_cache_that_is_not_an_object_is_replaced() {
    let w = with_about("embed-cache");
    w.write("run/labyrinth-sarina/embed-cache.json", "[1, 2, 3]");
    let url = embedding_server(|n| format!(r#"{{"embeddings": [{}]}}"#, vec!["[0.5, 0.25]"; n].join(", ")));
    let mut env = SAM.to_vec();
    env.push(("SARINA_EMBED_URL", &url));
    let (code, _) = w.ask(&TALK, &env);
    assert_eq!(code, 0);
    let cache = w.read("run/labyrinth-sarina/embed-cache.json").unwrap();
    assert!(cache.starts_with('{') && cache.contains("[0.5, 0.25]"), "{cache}");
}

#[test]
fn bytes_that_are_not_utf8_from_a_program_do_not_end_the_turn() {
    let w = with_about("bad-bytes");
    w.stand_in("sarina-tone", "printf 'calm \\377 lately\\n'");
    w.sarina(&format!(
        "route) printf 'chat\\n' ;;\nvault-search) printf 'Talks/2026-10.md  [meaning]\\n  - 2026-10-20 21:00 | they said: my cat \\377 fell | I said: Gravity.\\n' ;;\n{}",
        chat_answers("Pixel is fine.")
    ));
    let (code, out) = w.ask(&TALK, &[("SARINA_VAULT", "<D>/vault"), ("SARINA_OWNER_NAME", "Sam")]);
    assert_eq!((code, out.as_str()), (0, "Pixel is fine.\n"), "the Python ended the turn here (UnicodeDecodeError)");
    let q = asked(&w, "chat");
    assert!(q.contains("calm \u{fffd} lately"), "{q}");
    // the line shares "cat" with the question, so it is an earlier moment of it (ask::recall)
    assert!(q.contains("they said: my cat \u{fffd} fell"), "{q}");
}

/// `rel` under the made-up computer, holding these bytes.
fn write_bytes(w: &World, rel: &str, bytes: &[u8]) {
    let p = w.root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

#[test]
fn a_note_that_is_not_utf8_does_not_end_the_turn() {
    // a note saved in another encoding (Latin-1's e acute is the byte E9): each of these ended the turn before Sarina
    // was asked (UnicodeDecodeError), and the caller said "Sarina could not answer"
    let w = World::new("bad-notes");
    write_bytes(&w, "vault/Persona.md", b"Talk like a caf\xe9 owner.\n");
    write_bytes(
        &w,
        "vault/Entities/About Sam.md",
        b"# About Sam\n\n## Observations\n\n- Sam has a cat named Pix\xe9l \xe2\x80\x94 seen 3\xc3\x97, last 2026-10-01.\n",
    );
    write_bytes(
        &w,
        "vault/Entities/Inside jokes.md",
        b"# Inside jokes\n\n- 2026-10-02: they laughed when I said \"caf\xe9 cat\" (to: hello)\n",
    );
    write_bytes(&w, "vault/Jokes/2026-10.md", b"# Jokes\n\n- 2026-10-03 10:00 | they said: a joke | I said: A caf\xe9 walks into a bar.\n");
    write_bytes(&w, "home/.config/labyrinth/sarina.env", b"# caf\xe9\nSARINA_OWNER_NAME=Sam\n");
    write_bytes(&w, "run/labyrinth-sarina/conv-t1.session.last", b"hello caf\xe9\nHello to you.");
    w.sarina(&format!("route) printf 'chat\\n' ;;\n{}", chat_answers("Pixel is fine.")));
    let env = [("SARINA_VAULT", "<D>/vault"), ("LABYRINTH_TONE", "0")];
    let (code, out) = w.ask(&["--voice", "--conversation", "t1", "do you remember that joke about my cat"], &env);
    assert_eq!((code, out.as_str()), (0, "Pixel is fine.\n"));
    let calls = w.sarina_calls("chat");
    assert_eq!(calls.len(), 1, "{:?}", w.calls());
    let all = calls[0].join("\n");
    assert!(all.contains("Talk like a caf\u{fffd} owner."), "the persona, the byte shown as U+FFFD: {all}");
    assert!(all.contains("- Sam has a cat named Pix\u{fffd}l"), "what was learned: {all}");
    assert!(all.contains("caf\u{fffd} cat"), "the inside joke: {all}");
    // they laughed: the line is looked for in the note with the bad byte, and added to it
    let (code, _) = w.ask(&["--voice", "--conversation", "t1", "haha that is so funny you know"], &env);
    assert_eq!(code, 0);
    let jokes = std::fs::read(w.root.join("vault/Entities/Inside jokes.md")).unwrap();
    assert!(
        jokes.starts_with(b"# Inside jokes\n\n- 2026-10-02: they laughed when I said \"caf\xe9 cat\""),
        "the note's own bytes are kept"
    );
    assert!(String::from_utf8_lossy(&jokes).contains("they laughed when I said \"Pixel is fine.\""), "{}", String::from_utf8_lossy(&jokes));
    // a request for a joke reads the jokes told before
    let (code, _) = w.ask(&["--voice", "tell me a joke about my cat please"], &env);
    assert_eq!(code, 0);
}

#[test]
fn the_days_note_is_read_from_the_environments_vault() {
    let w = World::new("vault-env");
    for v in ["A", "B"] {
        std::fs::create_dir_all(w.root.join(v)).unwrap();
    }
    w.write("home/.config/labyrinth/sarina.env", &format!("SARINA_VAULT={}\nSARINA_SYSTEM=on\n", w.path("B")));
    w.sarina(&format!(
        "route) printf 'services,performance\\n' ;;\ndaily-report) printf 'All services run.\\n' ;;\n{}",
        chat_answers("All is well.")
    ));
    let (code, out) = w.ask(&["--voice", "how is the system doing today?"], &[("SARINA_VAULT", "<D>/A")]);
    assert_eq!((code, out.as_str()), (0, "All is well.\n"));
    assert_eq!(w.sarina_calls("daily-report"), [["--path", w.path("A").as_str(), "--max-age", "15"]]);
    assert!(asked(&w, "chat").contains("All services run."));
    // without one in the environment, sarina.env's is used
    let _ = std::fs::remove_file(w.root.join("calls.log"));
    let _ = std::fs::remove_file(w.root.join("run/labyrinth-sarina/route-cache.json"));
    let mut c = w.command("ask-sarina", &["--voice", "how is the system doing today?"], &[]);
    assert!(c.output().unwrap().status.success());
    assert_eq!(w.sarina_calls("daily-report"), [["--path", w.path("B").as_str(), "--max-age", "15"]]);
}

// ---- "open Steam" (the core's `sarina open-app`, which decides; rust/sarina/tests/open_app.rs)

/// What labyrinth-sarina-ask sets when the words came from the microphone.
const HEARD: (&str, &str) = ("LABYRINTH_VOICE_WHISPER_S", "0.4");

#[test]
fn a_heard_request_to_open_an_app_is_answered_without_the_model() {
    let w = World::new("open");
    w.sarina(&format!("open-app) printf 'Opening Steam.\\n' ;;\nroute) printf 'chat\\n' ;;\n{}", chat_answers("Not asked.")));
    let (code, out) = w.ask(&["--voice", "--conversation", "o1", "(Style hint: calm) Open Steam."], &[HEARD]);
    assert_eq!((code, out.as_str()), (0, "Opening Steam.\n"));
    assert_eq!(w.calls(), [["sarina", "open-app", "--", "Open Steam."]], "the words alone, and nothing else is run");
    let last = w.read("run/labyrinth-sarina/conv-o1.session.last");
    assert_eq!(last.as_deref(), Some("Open Steam.\nOpening Steam."), "the turn was kept");
    // it runs in the question's folder, as the chat would: that folder's policy holds
    w.sarina("open-app) printf 'In %s.\\n' \"$PWD\" ;;");
    let (_, out) = w.ask(&["--voice", "--cwd", &w.path("home"), "open Steam"], &[HEARD]);
    assert_eq!(out, format!("In {}.\n", w.path("home")));
}

#[test]
fn what_is_no_plain_request_goes_to_the_model_as_ever() {
    // the core says that it isn't one (status 1), that it is contained (3), or nothing at all
    for refusal in ["exit 1", "printf 'half' ; exit 3", ":"] {
        let w = World::new("open-not");
        w.sarina(&format!("open-app) {refusal} ;;\nroute) printf 'gaming\\n' ;;\n{}", chat_answers("It opens slowly.")));
        let (code, out) = w.ask(&["--voice", "why does Steam open so slowly"], &[HEARD]);
        assert_eq!((code, out.as_str()), (0, "It opens slowly.\n"), "{refusal}");
        assert_eq!(w.sarina_calls("open-app").len(), 1);
        let chat = &w.sarina_calls("chat")[0];
        assert!(chat.iter().any(|a| a.ends_with(",open_app")), "{chat:?}");
    }
}

#[test]
fn only_what_the_microphone_heard_opens_an_app() {
    let w = World::new("open-unheard");
    w.sarina(&format!("open-app) printf 'Opening Steam.\\n' ;;\nroute) printf 'gaming\\n' ;;\n{}", chat_answers("No.")));
    // the crash watch's question is spoken to as well, and nobody said it; a typed one is not spoken
    for args in [&["--voice", "open Steam"][..], &["open Steam"][..]] {
        let (code, out) = w.ask(args, &[]);
        assert_eq!((code, out.trim_end()), (0, "No."), "{args:?}");
    }
    assert_eq!(w.ask(&["open Steam"], &[HEARD]).0, 0);
    // and words without such a verb cost no look
    assert_eq!(w.ask(&["--voice", "close Steam"], &[HEARD]).0, 0);
    assert_eq!(w.sarina_calls("open-app"), Vec::<Vec<String>>::new());
    let chats = w.sarina_calls("chat");
    assert_eq!(chats.iter().filter(|c| c.iter().any(|a| a.contains("open_app"))).count(), 1, "the heard one alone: {chats:?}");
}

#[test]
fn the_answer_to_which_one_is_no_echo_of_the_question() {
    let w = World::new("open-which");
    let which = "Which one: Files from Flatpak or Files from the system? Say \"open\" and the name.";
    // the core's two answers: a request to open, and anything else
    w.sarina("open-app) case \"$3\" in open*) printf 'Opening Files.\\n' ;; *) exit 1 ;; esac ;;");
    let last = "run/labyrinth-sarina/conv-w1.session.last";
    let ask = |said: &str| {
        w.write(last, &format!("open steam and files\nOpening Steam. {which}"));
        w.ask(&["--voice", "--conversation", "w1", said], &[HEARD])
    };
    assert_eq!(ask("open Files from Flatpak"), (0, "Opening Files.\n".into()));
    assert_eq!(w.read(last).as_deref(), Some("open Files from Flatpak\nOpening Files."));
    // the question itself coming back still is one
    let (code, out) = ask("Which one: files from Flatpak or files from the system? Say open and the name.");
    assert_eq!((code, out.starts_with("I did not catch that")), (3, true), "{out}");
}
