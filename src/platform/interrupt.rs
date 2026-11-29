//! Noticing that Nap has been asked to stop.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

/// A flag that is raised when Nap should stop what it is doing.
///
/// Commands run in their own process group, so a Ctrl-C in the terminal
/// reaches Nap but not the command. The process runner watches this flag and
/// stops the command itself.
#[derive(Debug, Clone, Default)]
pub struct Interrupt(Arc<AtomicBool>);

impl Interrupt {
    /// A flag that only [`Interrupt::raise`] raises.
    pub fn new() -> Self {
        Self::default()
    }

    /// A flag raised by `SIGINT` (Ctrl-C), `SIGTERM` and `SIGHUP`.
    ///
    /// Once this is called those signals no longer end the process on their
    /// own: whoever holds the flag is expected to act on it.
    pub fn on_signals() -> io::Result<Self> {
        let interrupt = Self::new();
        for signal in [SIGINT, SIGTERM, SIGHUP] {
            signal_hook::flag::register(signal, Arc::clone(&interrupt.0))?;
        }
        Ok(interrupt)
    }

    /// Like [`Interrupt::on_signals`], and also calls `notify` each time one
    /// of those signals arrives, from a thread of its own. For a caller that
    /// is blocked waiting and needs waking up.
    pub fn on_signals_notify(notify: impl Fn() + Send + 'static) -> io::Result<Self> {
        let interrupt = Self::new();
        let mut signals = Signals::new([SIGINT, SIGTERM, SIGHUP])?;
        let flag = interrupt.clone();
        thread::Builder::new()
            .name("nap-signals".into())
            .spawn(move || {
                for _ in signals.forever() {
                    flag.raise();
                    notify();
                }
            })?;
        Ok(interrupt)
    }

    /// Raises the flag.
    pub fn raise(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// Whether the flag has been raised.
    pub fn is_raised(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}
