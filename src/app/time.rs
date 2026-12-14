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
    vocab::Yields,
};
use io_time::{Time, TimeInterrupted, TimeIo, TimeNow, TimeSleep, TimeSlot, TimeYield};

use crate::{app::AppView, poll};

/// The clock and the sleeps of an app.
pub struct AppTime {
    origin: Instant,
    shutdown: Arc<AtomicBool>,
}

/// Built from the [`AppView`]'s shutdown flag, its clock starting then.
impl app::Module<'_> for AppTime {
    type Vocab = Time;
    type View = Arc<AppView>;

    fn new(view: Arc<AppView>) -> Self {
        Self {
            origin: Instant::now(),
            shutdown: view.shutdown.clone(),
        }
    }
}

/// Serves io-time's time group, a sleep ending early at a shutdown with
/// [`TimeInterrupted`].
impl<V: TimeIo> Serve<Time, V> for AppTime {
    fn serve<B: HostBuffers>(&mut self, ask: TimeYield, answer: Answer<'_, V, B>) {
        match ask {
            TimeYield::Now(()) => {
                answer.reply(<V as Yields<TimeNow>>::reply(self.origin.elapsed()));
            }
            TimeYield::Sleep(duration) => {
                let slept = match poll::sleep(duration, &self.shutdown) {
                    true => Ok(()),
                    false => Err(TimeInterrupted),
                };

                answer.reply(<V as Yields<TimeSleep>>::reply(slept));
            }
        }
    }
}

/// The module `app!` reads.
pub type Module<'a> = AppTime;

/// Its slot.
pub type Slot = TimeSlot;
