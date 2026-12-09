//! Tarot for Sarina: readings with the person's own cards, a card of the day, a journal, lessons and quizzes, as an MCP
//! server on stdio (the `sarina-tarot` binary, the Tarot add-on's program). Ported from the Go program `sarina-tarot`; each
//! module names the Go file it came from in its first line. Three modules have no Go file: `json` (what Go's
//! `encoding/json` did by reflection), `words` (what Go's `regexp` did) and `store` (the folders and the files in them).
//!
//! What it must never do: reach the network (there is no network code), start any program but the window that sits beside
//! its own executable, send a signal, or write outside its own state, data and config folders.

pub mod deck;
pub mod journal;
pub mod json;
pub mod learn;
pub mod mcp;
pub mod menu;
pub mod methods;
pub mod parse;
pub mod prefetch;
pub mod reading;
pub mod store;
pub mod tools;
pub mod view;
pub mod words;
