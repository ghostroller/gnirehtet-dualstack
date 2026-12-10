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

use log::info;
use polling::Poller;
use std::cell::RefCell;
use std::io;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::selector::{Events, Selector};
use super::tunnel_server::TunnelServer;
use super::udp_connection::IDLE_TIMEOUT_SECONDS;
use crate::{RelayConfig, RelayStopHandle};

const TAG: &str = "Relay";
const CLEANING_INTERVAL: Duration = Duration::from_secs(60);

pub struct Relay {
    selector: Selector,
    tunnel_server: Rc<RefCell<TunnelServer>>,
}

impl Relay {
    pub fn bind(config: RelayConfig, poller: Arc<Poller>) -> io::Result<Self> {
        let mut selector = Selector::new(poller);
        let tunnel_server = TunnelServer::create(config, &mut selector)?;
        Ok(Self {
            selector,
            tunnel_server,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.tunnel_server.borrow().local_addr()
    }

    pub fn run(mut self, stop: &RelayStopHandle) -> io::Result<()> {
        info!(target: TAG, "Relay server started");
        let mut events = Events::new();
        // no connection may expire before the UDP idle timeout delay
        let mut next_cleaning_deadline = Instant::now() + Duration::from_secs(IDLE_TIMEOUT_SECONDS);
        while !stop.is_requested() {
            let timeout = next_cleaning_deadline.saturating_duration_since(Instant::now());
            match self.selector.poll(&mut events, timeout) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if stop.is_requested() {
                break;
            }

            let now = Instant::now();
            if now >= next_cleaning_deadline {
                self.tunnel_server.borrow_mut().clean_up(&mut self.selector);
                next_cleaning_deadline = now + CLEANING_INTERVAL;
            }

            self.selector.run_handlers(&events)?;
        }
        Ok(())
    }
}
