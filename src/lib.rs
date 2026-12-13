//! # mergewalk
//!
//! A from-scratch implementation of **Eg-walker** (Joseph Gentle and Martin
//! Kleppmann, *Collaborative Text Editing with Eg-walker: Better, Faster,
//! Smaller*, EuroSys 2025).
//!
//! * [`oplog::OpLog`] — the event graph: run-length encoded operations, parents,
//!   agent ids. This is all that is stored at rest.
//! * [`walker`] — the merge algorithm: a topological walk that builds a
//!   transient CRDT only across concurrent regions.
//! * [`btree_seq::BTreeSeq`] — the order-statistic B-tree used as that CRDT's
//!   sequence; [`naive_seq::NaiveSeq`] is the simple version.
//! * [`reference`] — an O(n^2) tombstone CRDT used as the fuzzing oracle.
//! * [`encoding`] — compact binary file format.
//! * [`sync`] — version-vector sync protocol over TCP.

pub mod branch;
pub mod btree_seq;
pub mod causalgraph;
pub mod encoding;
pub mod fuzz;
pub mod naive_seq;
pub mod oplog;
pub mod reference;
pub mod remote;
pub mod rng;
pub mod rope;
pub mod sync;
pub mod trace;
pub mod walker;

pub use branch::Branch;
pub use causalgraph::{Frontier, LV};
pub use oplog::OpLog;
