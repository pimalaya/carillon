//! # Unbuilt
//!
//! The notify module of a build without the `notify` cargo feature. A
//! configuration holding a notification is refused as it loads, so no
//! hook asks it; it answers every notification as unavailable.

use io_free::{
    app::{self, Serve},
    buffer::HostBuffers,
    pump::Answer,
    vocab::Yields,
};
use io_notify::{NotifySend, NotifySendError, NotifySendParams, NotifySlot};

/// Shows no notification.
pub struct NotifyUnbuilt;

/// Built from nothing.
impl app::Module<'_> for NotifyUnbuilt {
    type Vocab = NotifySend;
    type View = ();

    fn new((): ()) -> Self {
        Self
    }
}

/// Answers [`NotifySend`] with [`NotifySendError::Unavailable`].
impl<V: Yields<NotifySend>> Serve<NotifySend, V> for NotifyUnbuilt {
    fn serve<B: HostBuffers>(&mut self, _: NotifySendParams, answer: Answer<'_, V, B>) {
        answer.reply(V::reply(Err(NotifySendError::Unavailable)));
    }
}

/// The module `app!` reads.
pub type Module<'a> = NotifyUnbuilt;

/// Its slot.
pub type Slot = NotifySlot;
