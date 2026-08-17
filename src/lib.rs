#[cfg(feature = "chat")]
pub mod chat;
pub mod config;
pub mod error;
pub mod format;
pub mod html;
pub mod kiwix;
pub mod log;
pub mod server;
pub mod text;
pub mod units;
#[cfg(feature = "chat")]
pub mod web;

pub use config::Config;
pub use error::KiwixError;
pub use kiwix::KiwixClient;
pub use server::KiwixServer;
