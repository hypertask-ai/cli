use std::io::ErrorKind;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ureq::Error;
use ureq::unversioned::transport::{Buffers, ConnectionDetails, Connector, NextTimeout, Transport};

/// What the socket saw during one request, which ureq folds into a single "Peer disconnected" error.
#[derive(Clone, Debug, Default)]
pub struct Wire(Arc<Seen>);

#[derive(Debug, Default)]
struct Seen {
    received: AtomicBool,
    pending: AtomicBool,
    reset: AtomicBool,
}

impl Wire {
    pub fn clear(&self) {
        for flag in [&self.0.received, &self.0.pending, &self.0.reset] {
            flag.store(false, Ordering::Relaxed);
        }
    }

    pub fn was_reset(&self) -> bool {
        self.0.reset.load(Ordering::Relaxed)
    }

    /// The peer closed in the middle of a response head.
    pub fn is_partial(&self) -> bool {
        self.0.pending.load(Ordering::Relaxed)
    }

    /// The peer sent a complete interim response and then closed.
    pub fn is_answered(&self) -> bool {
        self.0.received.load(Ordering::Relaxed) && !self.is_partial()
    }

    fn note<T>(&self, outcome: &Result<T, Error>) {
        if let Err(Error::Io(source)) = outcome
            && matches!(source.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted)
        {
            self.0.reset.store(true, Ordering::Relaxed);
        }
    }
}

impl<In: Transport> Connector<In> for Wire {
    type Out = Observed<In>;

    fn connect(&self, _: &ConnectionDetails, chained: Option<In>) -> Result<Option<Self::Out>, Error> {
        Ok(chained.map(|inner| Observed { inner, wire: self.clone() }))
    }
}

#[derive(Debug)]
pub struct Observed<T> {
    inner: T,
    wire: Wire,
}

impl<T: Transport> Transport for Observed<T> {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        let sent = self.inner.transmit_output(amount, timeout);
        self.wire.note(&sent);
        sent
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        let before = self.inner.buffers().input().len();
        let progress = self.inner.await_input(timeout);
        let after = self.inner.buffers().input().len();
        self.wire.note(&progress);
        self.wire.0.pending.store(after > 0, Ordering::Relaxed);
        if after > before {
            self.wire.0.received.store(true, Ordering::Relaxed);
        }
        progress
    }

    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }

    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}
