//! Independent experimental host. No dependency on the existing client runtime.
pub mod candidate_exchange;
pub mod config;
pub mod congestion;
pub mod diagnostics;
pub mod h264;
#[cfg(windows)]
pub mod identity;
pub mod media;
pub mod negotiation;
pub mod protocol;
pub mod recovery;
mod relay_policy;
pub mod route;
#[cfg(windows)]
pub mod session;
pub mod signaling;
pub mod transport;
#[cfg(windows)]
pub mod windows;
