/*
 * Copyright (C) 2017 Genymobile
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

pub use polling::Events;
use polling::{AsSource, PollMode, Poller};
use slab::Slab;
use std::io;
use std::ops::{BitOr, BitOrAssign, Deref};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ready(u8);

impl Ready {
    pub fn empty() -> Self {
        Self(0)
    }

    pub fn readable() -> Self {
        Self(1)
    }

    pub fn writable() -> Self {
        Self(2)
    }

    pub fn is_readable(self) -> bool {
        self.0 & Self::readable().0 != 0
    }

    pub fn is_writable(self) -> bool {
        self.0 & Self::writable().0 != 0
    }

    fn event(self, token: Token) -> polling::Event {
        polling::Event::new(token.0, self.is_readable(), self.is_writable())
    }
}

impl BitOr for Ready {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for Ready {
    fn bitor_assign(&mut self, rhs: Self) {
        *self = *self | rhs;
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Token(pub usize);

pub struct Event(polling::Event);

impl Event {
    pub fn readiness(&self) -> Ready {
        Ready(u8::from(self.0.readable) | (u8::from(self.0.writable) << 1))
    }
}

// Delete the registration before closing its socket, including on early exits.
pub struct Registered<S: AsSource> {
    socket: S,
    poller: Option<Arc<Poller>>,
}

impl<S: AsSource> Registered<S> {
    pub fn new(socket: S) -> Self {
        Self {
            socket,
            poller: None,
        }
    }

    fn deregister(&mut self) -> io::Result<()> {
        if let Some(poller) = &self.poller {
            poller.delete(&self.socket)?;
            self.poller = None;
        }
        Ok(())
    }
}

impl<S: AsSource> Deref for Registered<S> {
    type Target = S;

    fn deref(&self) -> &S {
        &self.socket
    }
}

impl<S: AsSource> Drop for Registered<S> {
    fn drop(&mut self) {
        if let Err(err) = self.deregister() {
            log::warn!(target: "Selector", "Cannot deregister dropped socket: {}", err);
        }
    }
}

type EventHandler = dyn Fn(&mut Selector, Event);

pub struct Selector {
    poller: Arc<Poller>,
    handlers: Slab<Rc<EventHandler>>,
    // Defer token reuse until the current batch has been handled.
    removed: Vec<Token>,
    failure: Option<io::Error>,
}

impl Selector {
    pub fn new(poller: Arc<Poller>) -> Self {
        Self {
            poller,
            handlers: Slab::with_capacity(1024),
            removed: Vec::new(),
            failure: None,
        }
    }

    pub fn register<S: AsSource, H: Fn(&mut Selector, Event) + 'static>(
        &mut self,
        source: &mut Registered<S>,
        handler: H,
        interest: Ready,
    ) -> io::Result<Token> {
        assert!(source.poller.is_none());
        let entry = self.handlers.vacant_entry();
        let token = Token(entry.key());
        // SAFETY: Registered owns the socket, exposes shared access only, and
        // deletes the registration before dropping the socket.
        unsafe {
            self.poller.add_with_mode(
                &source.socket.source(),
                interest.event(token),
                PollMode::Level,
            )?
        };
        source.poller = Some(self.poller.clone());
        entry.insert(Rc::new(handler));
        Ok(token)
    }

    pub fn reregister<S: AsSource>(
        &self,
        source: &Registered<S>,
        token: Token,
        interest: Ready,
    ) -> io::Result<()> {
        self.poller
            .modify_with_mode(&source.socket, interest.event(token), PollMode::Level)
    }

    pub fn deregister<S: AsSource>(
        &mut self,
        source: &mut Registered<S>,
        token: Token,
    ) -> io::Result<()> {
        self.removed.push(token);
        source.deregister()
    }

    pub fn fail(&mut self, error: io::Error) {
        if self.failure.is_none() {
            self.failure = Some(error);
        }
    }

    pub fn poll(&self, events: &mut Events, timeout: Duration) -> io::Result<usize> {
        events.clear();
        self.poller.wait(events, Some(timeout))
    }

    pub fn run_handlers(&mut self, events: &Events) -> io::Result<()> {
        for event in events.iter() {
            if let Some(handler) = self.handlers.get(event.key).cloned() {
                handler(self, Event(event));
            }
            if let Some(error) = self.failure.take() {
                return Err(error);
            }
        }

        for token in self.removed.drain(..) {
            self.handlers.remove(token.0);
        }
        Ok(())
    }
}
