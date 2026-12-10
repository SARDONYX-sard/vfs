//! OS independent overlay core.
//!
//! * [`builder::OverlayBuilder`] is the mutable, controller-side tree that the
//!   usvfs-compatible API (`usvfsVirtualLinkFile`, ...) mutates. Layer
//!   priority is resolved here: later links win.
//! * [`builder::OverlayBuilder::build`] freezes it into a flat,
//!   position-independent [`format`] blob.
//! * [`snapshot::Snapshot`] is a zero-copy, read-only view over that blob.
//!   Hooked processes map the blob from shared memory and look paths up in it
//!   directly: no deserialization, no locks, no per-layer `exists()` calls.
//!
//! Nothing in this crate touches Windows APIs. Physical-file queries needed
//! while building (does this directory exist?) are injected as closures.

pub mod builder;
pub mod format;
pub mod snapshot;

pub use builder::{LinkError, OverlayBuilder, SnapshotBlob};
pub use format::{Metadata, NodeFlags};
pub use snapshot::{FormatError, NodeRef, Snapshot};
