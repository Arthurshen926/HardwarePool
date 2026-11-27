#![forbid(unsafe_code)]
//! Native worker transport. A binding owns its counter and replay window across carriers.

mod channel;
pub use channel::*;
mod fabric;
pub use fabric::*;
mod delivery;
mod keys;
mod path;
mod record;
pub mod usb;

pub use delivery::*;
pub use keys::*;
pub use path::*;
pub use record::*;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid CDP1 record, binding or control transition")]
    Invalid,
    #[error("CDP1 authentication failed")]
    Authentication,
    #[error("duplicate or late CDP1 record")]
    Replay,
    #[error("CDP1 key requires rotation")]
    Rekey,
    #[error("CDP1 bounded resource exhausted")]
    Capacity,
    #[error("CDP1 binding or path expired")]
    Expired,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
