//! # HTTP host
//!
//! What the JMAP, DAV, Microsoft Graph, Gmail, Google Calendar and Google
//! People backends run their library's commands on: an [`App`] of its own
//! and the session state the library lends each command, which holds
//! io-http's layer (one connection per origin, an idle one the server
//! closed opened again, no redirect followed by itself) and the
//! credential.
//!
//! A host is built per connection from a view of its backend, and a fresh
//! one replaces it with a fresh credential and proxy password, its app
//! closing the old connections as it drops.

use anyhow::Error;

use crate::app::{App, net::labelled};

/// The app of one HTTP session, beside the `session` its library's
/// commands are lent.
pub struct HttpHost<S> {
    /// The app the commands run on.
    pub app: App<'static>,
    /// What the commands are lent: the layer, the credential, the session.
    pub session: S,
}

impl<S> HttpHost<S> {
    /// Forgets the silence an earlier request failed on, before the
    /// requests whose failure [`Self::silenced`] labels.
    pub fn forget_silence(&mut self) {
        self.app.modules.net.forget_silence();
    }

    /// `err`, the server's silence named above it when a read of the app
    /// timed out on it.
    pub fn silenced(&self, err: Error) -> Error {
        labelled(err, self.app.modules.net.silent())
    }
}
