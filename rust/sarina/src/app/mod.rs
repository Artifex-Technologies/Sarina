//! Not in Go (SAR-138): Sarina's local app interface, `sarina app-host`. A per-user program on a Unix socket of this
//! account (no TCP port, no web server, no token: the account is the credential) through which a window on this machine
//! follows and steers the one ongoing conversation: the run's events as they happen, the approval cards, starting,
//! stopping and resuming, the saved conversations, the memory review queue and the tiers. The protocol is
//! docs/CONTRACTS.md "The app host".
//!
//! - [`state`], [`cards`], [`readers`]: what the console (`gui`) and the host share, moved here from `gui`
//! - [`host`]: the conversation, the run, the cards, the event ring
//! - [`wire`]: the line protocol on one connection
//! - [`socket`]: the socket, the peer check, socket activation, the accept loop and the idle end
//! - [`notes`]: which notes there are and how they are linked, for a window that shows them
//! - [`watch`]: the session folder watched, for `sessions_changed`, and the vault, for `notes_changed`
//! - [`workspace`]: the folder Sarina works in, `Sarina` in the documents folder by default

pub mod cards;
pub mod host;
pub mod notes;
pub mod readers;
pub mod socket;
pub mod state;
pub mod watch;
pub mod wire;
pub mod workspace;

#[cfg(test)]
mod tests;
