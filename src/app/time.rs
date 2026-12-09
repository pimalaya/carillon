//! # Time
//!
//! Carillon's time module: a monotonic clock, and the sleeps of an IMAP
//! watch polling its mailbox, which a shutdown ends at once
//! ([`poll::sleep`]).

use std::{
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

use io_free::{
    app::{self, Serve},
    buffer::HostBuffers,
    pump::Answer,
    slot,
    time::{Time, TimeInterrupted, TimeIo, TimeNow, TimeSleep, TimeYield},
    vocab::Yields,
};

use crate::{app::AppView, poll};

/// The clock and the sleeps of an app.
pub struct AppTime<'a> {
    origin: Instant,
    shutdown: &'a Arc<AtomicBool>,
}

/// Built from the [`AppView`]'s shutdown flag, its clock starting then.
impl<'a> app::Module<'a> for AppTime<'a> {
    type Vocab = Time;
    type View = &'a AppView;

    fn new(view: &'a AppView) -> Self {
        Self {
            origin: Instant::now(),
            shutdown: &view.shutdown,
        }
    }
}

/// Serves io-free's time group, a sleep ending early at a shutdown with
/// [`TimeInterrupted`].
impl<V: TimeIo> Serve<Time, V> for AppTime<'_> {
    fn serve<B: HostBuffers>(&mut self, ask: TimeYield, answer: Answer<'_, V, B>) {
        match ask {
            TimeYield::Now(()) => {
                answer.reply(<V as Yields<TimeNow>>::reply(self.origin.elapsed()));
            }
            TimeYield::Sleep(duration) => {
                let slept = match poll::sleep(duration, self.shutdown) {
                    true => Ok(()),
                    false => Err(TimeInterrupted),
                };

                answer.reply(<V as Yields<TimeSleep>>::reply(slept));
            }
        }
    }
}

/// The module `app!` reads.
pub type Module<'a> = AppTime<'a>;

/// Its slot.
pub type Slot = slot::Time;
