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

use log::*;
use socket2::{Domain, Protocol, Socket, Type};
use std::cell::RefCell;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::ptr;
use std::rc::{Rc, Weak};

use super::client::Client;
use super::selector::{Event, Ready, Registered, Selector};
use crate::{IpMode, RelayConfig};

const TAG: &str = "TunnelServer";

pub struct TunnelServer {
    self_weak: Weak<RefCell<TunnelServer>>,
    clients: Vec<Rc<RefCell<Client>>>,
    tcp_listener: Registered<TcpListener>,
    next_client_id: u32,
    ip_mode: IpMode,
}

impl TunnelServer {
    pub fn create(config: RelayConfig, selector: &mut Selector) -> io::Result<Rc<RefCell<Self>>> {
        let tcp_listener = Self::start_socket(config.port)?;
        let rc = Rc::new(RefCell::new(Self {
            self_weak: Weak::new(),
            clients: Vec::new(),
            tcp_listener: Registered::new(tcp_listener),
            next_client_id: 0,
            ip_mode: config.ip_mode,
        }));

        // keep a shared reference to this
        rc.borrow_mut().self_weak = Rc::downgrade(&rc);

        let rc2 = rc.clone();
        // must anotate selector type: https://stackoverflow.com/a/44004103/1987178
        let handler =
            move |selector: &mut Selector, event| rc2.borrow_mut().on_ready(selector, event);
        selector.register(
            &mut rc.borrow_mut().tcp_listener,
            handler,
            Ready::readable(),
        )?;
        Ok(rc)
    }

    fn start_socket(port: u16) -> io::Result<TcpListener> {
        let listener = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
        #[cfg(unix)]
        listener.set_reuse_address(true)?;
        listener.set_nonblocking(true)?;
        let addr = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port);
        listener.bind(&addr.into())?;
        listener.listen(128)?;
        Ok(listener.into())
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.tcp_listener.local_addr()
    }

    fn on_ready(&mut self, selector: &mut Selector, _: Event) {
        match self.tcp_listener.accept() {
            Ok((stream, _)) => {
                if let Err(error) = self.accept_client(selector, stream) {
                    warn!(target: TAG, "Cannot initialize client: {}", error);
                }
            }
            Err(error) => match error.kind() {
                io::ErrorKind::WouldBlock
                | io::ErrorKind::Interrupted
                | io::ErrorKind::ConnectionAborted => (),
                _ => selector.fail(error),
            },
        }
    }

    fn accept_client(&mut self, selector: &mut Selector, stream: TcpStream) -> io::Result<()> {
        stream.set_nonblocking(true)?;
        let client_id = self.next_client_id;
        self.next_client_id = self.next_client_id.wrapping_add(1);
        let weak = self.self_weak.clone();
        let on_client_closed = Box::new(move |client: &Client| {
            if let Some(rc) = weak.upgrade() {
                let mut tunnel_server = rc.borrow_mut();
                tunnel_server.remove_client(client);
            } else {
                warn!(
                    target: TAG,
                    "on_client_closed called but no tunnel_server available"
                );
            }
        });
        let client = Client::create(client_id, selector, stream, on_client_closed, self.ip_mode)?;
        self.clients.push(client);
        info!(target: TAG, "Client #{} connected", client_id);
        Ok(())
    }

    fn remove_client(&mut self, client: &Client) {
        info!(target: TAG, "Client #{} disconnected", client.id());
        let index = self
            .clients
            .iter()
            .position(|item| {
                // compare pointers to find the client to remove
                ptr::eq(client, item.as_ptr())
            })
            .expect("Trying to remove an unknown client");
        self.clients.swap_remove(index);
    }

    pub fn clean_up(&mut self, selector: &mut Selector) {
        for client in &self.clients {
            client.borrow_mut().clean_expired_connections(selector);
        }
    }
}
