//! Not in Go: "open Steam" (SAR-81), the one thing a spoken request starts. An installed app and nothing else: which one
//! is decided here, by fixed rules, from the words the person said in this turn ([`words`]) and the desktop's own entries
//! ([`entries`]); [`start`] starts it outside Sarina, as the desktop does.
//!
//! Two ways lead here. A sentence that is only the request never reaches the model: the voice program runs
//! `sarina open-app` ([`command`]). In a longer one the model has the tool `open_app` ([`tool`]), which a session gets only
//! while the person's own words ask for an app; its one argument chooses among the apps those words name.
//!
//! What it must never do: start anything a page, a note, a tool result or the model names, pass an app an argument, a
//! file or an address, use a shell, or start anything while the screen is locked or Heimdall contains Sarina.

pub mod entries;
pub mod start;
pub mod words;

use std::sync::{Arc, Mutex};

use crate::goany::Any;
use crate::tools::registry::{Output, Tool, ToolError};
use entries::App;
use words::{Ask, Reading};

pub type Getenv<'a> = &'a dyn Fn(&str) -> String;

/// The tool's name.
pub const TOOL: &str = "open_app";
/// What was said longer than this is no request to open an app.
const MAX_SAID: usize = 2000;
/// The most apps a question names.
const MAX_NAMED: usize = 4;

/// What `said` asks for, and the apps it was read against; None when no part of it asks to open anything.
fn read(said: &str, getenv: Getenv) -> Option<(Vec<App>, Reading)> {
    if said.len() > MAX_SAID || !words::asks_to_open(said) {
        return None;
    }
    let apps = entries::load(getenv);
    let r = words::read(said, &apps, getenv);
    (!r.asks.is_empty()).then_some((apps, r))
}

/// Opens what one request asks for; the sentence that says what happened. Err: nothing was opened, and why.
fn open(ask: &Ask, apps: &[App], getenv: Getenv) -> Result<String, String> {
    match ask.fits.as_slice() {
        [] => Err(format!("There's no app called {} installed.", ask.said)),
        [one] => start::open(&apps[*one], getenv),
        many => {
            let mut names: Vec<&str> = many.iter().take(MAX_NAMED).map(|&i| apps[i].label.as_str()).collect();
            let last = if many.len() > MAX_NAMED { "another one" } else { names.pop().unwrap_or_default() };
            Err(format!("Which one: {} or {last}? Say \"open\" and the name.", names.join(", ")))
        }
    }
}

/// `sarina open-app WHAT WAS SAID`: opens the apps a sentence asks for when it is nothing else, and prints what to answer.
/// Status 1 and nothing printed: it isn't that, or the policy denies the tool, and the model is asked as ever.
pub fn command(env: &mut crate::cli::Env, args: &[String]) -> i32 {
    let args = if args.first().is_some_and(|a| a == "--") { &args[1..] } else { args };
    let said = args.join(" ");
    if said.trim().is_empty() {
        env.eprintln("usage: sarina open-app WHAT WAS SAID");
        return 2;
    }
    let getenv = env.getenv_owned();
    let Some((apps, r)) = read(&said, &*getenv).filter(|(_, r)| r.plain) else { return 1 };
    let policy = crate::cli::extcmd::policy_here(env);
    if !policy.fatal.is_empty() || !policy.denied(TOOL).is_empty() {
        return 1;
    }
    let answer: Vec<String> = match start::refused(&*getenv) {
        Some(why) => vec![why],
        None => r.asks.iter().map(|a| open(a, &apps, &*getenv).unwrap_or_else(|why| why)).collect(),
    };
    env.println(&answer.join(" "));
    0
}

/// The tool `open_app` for a session whose first message was spoken: only when what was said asks for an app.
pub fn tool(said: &str, getenv: crate::cli::Getenv) -> Option<Tool> {
    let (apps, r) = read(said, &*getenv)?;
    // what was opened already, so a model that calls twice opens it once
    let done: Mutex<Vec<Ask>> = Mutex::default();
    Some(crate::tools::defs::tool(
        TOOL,
        Arc::new(move |args, _| {
            let app = match args.get("app") {
                Some(Any::String(s)) => s.as_str(),
                _ => "",
            };
            let denied = |why: String| Output { error: Some(ToolError::Denied(why)), ..Output::default() };
            let Some(ask) = asked(app, &r.asks, &apps, &*getenv) else {
                return denied("The person didn't ask for that app in this message, so nothing was opened.".into());
            };
            if let Some(why) = start::refused(&*getenv) {
                return denied(why);
            }
            let mut done = done.lock().unwrap_or_else(|p| p.into_inner());
            if done.contains(ask) {
                return Output { content: "It was opened already.".into(), ..Output::default() };
            }
            match open(ask, &apps, &*getenv) {
                Ok(content) => {
                    done.push(ask.clone());
                    Output { content, ..Output::default() }
                }
                Err(why) => Output { error: Some(ToolError::Failed(why)), ..Output::default() },
            }
        }),
    ))
}

/// The request of the person's that `app`, the model's word for it, means.
fn asked<'a>(app: &str, asks: &'a [Ask], apps: &[App], getenv: Getenv) -> Option<&'a Ask> {
    let name = words::normal(app);
    let fits = words::find(&name, false, apps, getenv);
    asks.iter().find(|a| words::normal(&a.said) == name || fits.iter().any(|f| a.fits.contains(f)))
}
