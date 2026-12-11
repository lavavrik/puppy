//! BitTorrent engine for puppy: librqbit inside, puppy's `Engine` trait outside. No
//! librqbit type appears in this crate's public API.

mod engine;
mod fastresume;
mod map;
mod parts;
mod poll;
pub mod remote;
mod seeding;
mod selection;
mod source;
mod storage;

pub use engine::{TorrentEngine, TorrentEngineOptions};
pub use selection::resolve;
