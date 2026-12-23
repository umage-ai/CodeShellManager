//! Owned wire types of the CodeShellManager peer protocol (`docs/design/remote-csm.md` 2.2).
//!
//! The engine's read model (`csm_engine::Snapshot`, `SessionView`, `Event`) is serialise-only and
//! borrows `&'static str` for its labels. A client on another machine has to read the same data
//! back, so this crate holds owned mirrors of those types that derive both `Serialize` and
//! `Deserialize`. The conversions from the engine types live in `csm-engine`, which may depend on
//! this crate (it sits at L0, below the engine). This crate depends on nothing in the workspace:
//! it is the pure bottom of the layer map.
//!
//! Field names and serde shapes match the engine's own JSON, so a value serialised by the engine
//! reads back here unchanged. Engine data that is not on the wire yet (add-on summaries, layouts,
//! window slots, the inspector tab, the shutdown progress and the look of a session) is left out
//! on purpose; each comes with its own owned mirror when a client needs it.
//!
//! Compatibility: adding a field or an event variant is additive and keeps [`WIRE_VERSION`]. A
//! field that changes meaning bumps it. Consumers must ignore events they do not know.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

//!
//! # The peer link
//!
//! The same crate holds the link's protocol (`docs/design/remote-csm.md` sections 3 and 4), layer
//! by layer, outermost first. It is pure: no I/O, no clock, no randomness, and it never panics on
//! bytes from the network.
//!
//! 1. [`frame`]: `u32 BE length || payload` on the TCP stream, one Noise message per frame.
//! 2. [`noise`]: the Noise parameters and the "peer" prologue (distinct from the phone remote's),
//!    the check code and the rekey counter.
//! 3. [`codec`]: what a Noise message carries: control JSON ([`msg::Msg`]), terminal bytes with
//!    absolute offsets, the serialized-grid attach, and typed input.
//! 4. [`msg`] and [`delta`]: the message set, and snapshot deltas over the DTOs below.
//! 5. [`pairing`] and [`addr`]: the pairing link (`csm://pair#...`, with a `tcp://` address), the
//!    exchange inside the pairing channel, and the rule that the server never binds `0.0.0.0` or
//!    `::` unless the person chose "all interfaces".
//!
//! `vectors/*.json` are the shared test vectors (`tests/vectors.rs` rewrites them with
//! `CSM_UPDATE_VECTORS=1`).

pub mod addr;
pub mod codec;
pub mod delta;
mod event;
pub mod frame;
pub mod ids;
pub mod keys;
pub mod limits;
pub mod msg;
pub mod noise;
pub mod pairing;
mod snapshot;

pub use event::{Event, WireMessage};
pub use snapshot::{
    AgentState, ClosedView, GroupInfo, GroupView, OpenWithEntry, OpenWithTarget, PhaseProgress, RunPhase, RunView, SessionView, Snapshot, Status, Subagent,
    SubagentsReport, WorkflowRun,
};

/// The version of this wire format. Bumped when a field or variant changes meaning; additive
/// changes keep it.
pub const WIRE_VERSION: u32 = 1;
