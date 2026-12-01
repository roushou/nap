//! macOS and Linux implementations of the engine traits: processes and
//! signals, notifications, waiting for confirmation, machine facts, file
//! search, path watching, the service unit and the daemon lock.
//!
//! Whatever differs between the two systems is decided here, in one place,
//! so the rest of Nap never has to ask which one it is running on.

mod confirm;
mod facts;
mod interrupt;
mod items;
mod lock;
mod notify;
mod process;
mod service;
#[cfg(test)]
mod test_support;
mod watch;

pub use confirm::PendingConfirmations;
pub use facts::SystemFacts;
pub use interrupt::Interrupt;
pub use items::FsItems;
pub use lock::InstanceLock;
pub use notify::ToolNotifier;
pub use process::UnixProcessRunner;
pub use service::{Service, ServiceSpec, SystemTools};
pub use watch::FsWatcher;
