//! # Watch
//!
//! Carillon's IMAP watch module: what io-imap's mailbox watch hands over,
//! its opening and each change, reaches the sink the IMAP backend lends
//! it for the watch's run.

use io_free::{
    app::{self, Serve},
    buffer::HostBuffers,
    pump::Answer,
    vocab::Yields,
};
use io_imap::watch::{
    ImapMailboxWatch, ImapMailboxWatchEmit, ImapMailboxWatchOpen, ImapMailboxWatchYield,
};

/// Where the requests of a mailbox watch go.
#[derive(Default)]
pub struct AppWatch<'a> {
    /// Takes the opening and each change, in order; none drops them.
    pub sink: Option<Box<dyn FnMut(ImapMailboxWatchYield) + 'a>>,
}

/// Built from nothing, with no sink.
impl<'a> app::Module<'a> for AppWatch<'a> {
    type Vocab = ImapMailboxWatch;
    type View = ();

    fn new((): ()) -> Self {
        Self::default()
    }
}

/// Hands each request to the sink, then lets the watch go on.
impl<V> Serve<ImapMailboxWatch, V> for AppWatch<'_>
where
    V: Yields<ImapMailboxWatchEmit> + Yields<ImapMailboxWatchOpen>,
{
    fn serve<B: HostBuffers>(&mut self, ask: ImapMailboxWatchYield, answer: Answer<'_, V, B>) {
        let reply = match ask {
            ImapMailboxWatchYield::Emit(_) => <V as Yields<ImapMailboxWatchEmit>>::reply(()),
            ImapMailboxWatchYield::Open(()) => <V as Yields<ImapMailboxWatchOpen>>::reply(()),
        };

        if let Some(sink) = &mut self.sink {
            sink(ask);
        }

        answer.reply(reply);
    }
}

/// The module `app!` reads.
pub type Module<'a> = AppWatch<'a>;

/// Its slot: the watch's own vocabulary.
pub type Slot = ImapMailboxWatch;
