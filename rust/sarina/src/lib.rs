//! Sarina's Go core (`go/`), ported to Rust piece by piece and proved against the Go code (docs/RUST_PORT.md). Each module
//! names the Go package or file it comes from in its first line.

pub mod addons;
pub mod agent;
pub mod agents;
pub mod analysiscache;
pub mod app;
pub mod chymaera;
pub mod cli;
pub mod config;
pub mod convmark;
pub mod council;
pub mod cryptotools;
pub mod daily;
pub mod desktop;
pub mod dirlock;
pub mod doctor;
pub mod embed;
pub mod flagx;
pub mod fleet;
pub mod forge;
pub mod fuzzing;
pub mod goany;
pub mod goctx;
pub mod goerr;
pub mod goflag;
pub mod gohttp;
pub mod gohttpd;
pub mod gojson;
pub mod gomath;
pub mod gonetip;
pub mod goos;
pub mod gopath;
pub mod gorand;
mod gorand_cooked;
pub mod goregexp;
pub mod gosort;
pub mod gostruct;
pub mod gotext;
pub mod gotime;
pub mod gourl;
pub mod guard;
pub mod gui;
pub mod heimdall;
pub mod helpers;
pub mod insight;
pub mod limbo;
pub mod llm;
pub mod mcp;
pub mod memory;
pub mod openapp;
pub mod policy;
pub mod pyfmt;
pub mod quantum;
pub mod reverse;
pub mod route;
pub mod runkit;
pub mod service;
pub mod session;
pub mod sessionsearch;
pub mod shellparse;
pub mod skills;
pub mod spoken;
pub mod stego;
pub mod sysinfo;
pub mod testguard;
pub mod tiers;
pub mod tone;
pub mod tools;
pub mod trachtenberg;
pub mod trust;
pub mod tz;
pub mod vault;
pub mod vecindex;
pub mod version;

// The crate's own unit tests run under the same made-up home and XDG folders as the integration tests: made before
// `main`, while the test binary has one thread (tests/common/home.rs says why).
#[cfg(test)]
#[allow(dead_code)]
#[path = "../tests/common/home.rs"]
mod made_up_home;
#[cfg(test)]
#[path = "../../testing/program.rs"]
mod test_program;
