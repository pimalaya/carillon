//! # Time
//!
//! Carillon's time module: a monotonic clock, the wall clock, and the
//! sleeps of a watch, which a shutdown ends at once ([`poll::sleep`]).

use std::{
    sync::{Arc, atomic::AtomicBool},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use io_free::{
    app::{self, Serve},
    buffer::HostBuffers,
    pump::Answer,
    vocab::Yields,
};
use io_time::{Time, TimeInterrupted, TimeIo, TimeNow, TimeSleep, TimeSlot, TimeWall, TimeYield};

use crate::{app::AppView, poll};

/// The clocks and the sleeps of an app.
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
/// [`TimeInterrupted`], the wall clock read as io-time-std reads it.
impl<V: TimeIo + Yields<TimeWall>> Serve<Time, V> for AppTime {
    fn serve<B: HostBuffers>(&mut self, ask: TimeYield, answer: Answer<'_, V, B>) {
        match ask {
            TimeYield::Now(()) => {
                answer.reply(<V as Yields<TimeNow>>::reply(self.origin.elapsed()));
            }
            TimeYield::Wall(()) => {
                let wall = SystemTime::now().duration_since(UNIX_EPOCH);
                let wall = wall.unwrap_or_default();
                answer.reply(<V as Yields<TimeWall>>::reply(wall));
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
