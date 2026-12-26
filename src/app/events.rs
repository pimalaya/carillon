//! # Events
//!
//! Carillon's events module: what a watch running on the app emits,
//! io-pim's [`PimEvent`], reaches the sink its backend lends the app for
//! the watch's run.

use io_free::app::Listen;
use io_pim::watch::PimEvent;

/// Where the events of a watch go.
#[derive(Default)]
pub struct AppEvents<'a> {
    /// Takes each event, in order; none drops them.
    pub sink: Option<Box<dyn FnMut(PimEvent) + 'a>>,
}

/// Built from nothing, with no sink.
impl<'a> Listen<'a> for AppEvents<'a> {
    type Event = PimEvent;
    type View = ();

    fn new((): ()) -> Self {
        Self::default()
    }

    fn listen(&mut self, event: PimEvent) {
        if let Some(sink) = &mut self.sink {
            sink(event);
        }
    }
}

/// The module `app!` reads.
pub type Module<'a> = AppEvents<'a>;
