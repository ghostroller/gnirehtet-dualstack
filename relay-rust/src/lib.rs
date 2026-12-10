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

mod relay;
pub use crate::relay::byte_buffer;

use crate::relay::Relay;
use polling::Poller;
use std::io;
use std::net::{Ipv6Addr, SocketAddr, TcpListener, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Weak};
use std::thread::{self, JoinHandle};

/// Run an IPv4 relay on the calling thread. Use [`start_relay`] to manage its lifetime.
pub fn relay(port: u16) -> io::Result<()> {
    let poller = Arc::new(Poller::new()?);
    let stop = RelayStopHandle::new(&poller);
    Relay::bind(RelayConfig::new(port), poller)?.run(&stop)
}

/// IP families forwarded within the ADB tunnel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpMode {
    Ipv4Only,
    /// Enable after confirming dual-stack APK support and host IPv6 connectivity.
    DualStack,
}

/// Settings for a relay listening on IPv4 loopback.
#[derive(Clone, Copy, Debug)]
pub struct RelayConfig {
    port: u16,
    ip_mode: IpMode,
}

impl RelayConfig {
    /// Use port `0` to let the OS assign an available port.
    pub fn new(port: u16) -> Self {
        Self {
            port,
            ip_mode: IpMode::Ipv4Only,
        }
    }

    pub fn with_ip_mode(mut self, ip_mode: IpMode) -> Self {
        self.ip_mode = ip_mode;
        self
    }
}

/// A stop request that can be sent from another thread, including a host signal handler thread.
#[derive(Clone)]
pub struct RelayStopHandle {
    requested: Arc<AtomicBool>,
    poller: Weak<Poller>,
}

impl RelayStopHandle {
    fn new(poller: &Arc<Poller>) -> Self {
        Self {
            requested: Arc::new(AtomicBool::new(false)),
            poller: Arc::downgrade(poller),
        }
    }

    /// Request shutdown and wake the event loop. Repeated requests are safe.
    pub fn request_stop(&self) -> io::Result<()> {
        self.requested.store(true, Ordering::Release);
        if let Some(poller) = self.poller.upgrade() {
            poller.notify()?;
        }
        Ok(())
    }

    fn is_requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }
}

/// Owns a running relay thread. Dropping the handle requests shutdown without waiting.
#[must_use = "keep the handle to manage the relay lifetime"]
pub struct RelayHandle {
    address: SocketAddr,
    ip_mode: IpMode,
    stop: RelayStopHandle,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl RelayHandle {
    /// The bound listener address, including the selected port when configured with port `0`.
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    pub fn stop_handle(&self) -> RelayStopHandle {
        self.stop.clone()
    }

    /// The forwarding mode selected for this listener.
    pub fn ip_mode(&self) -> IpMode {
        self.ip_mode
    }

    /// Request shutdown and wake the event loop. Call [`Self::wait`] to join the worker.
    pub fn request_stop(&self) -> io::Result<()> {
        self.stop.request_stop()
    }

    /// Check whether calling [`Self::wait`] will collect a finished worker.
    pub fn is_finished(&self) -> bool {
        self.worker.as_ref().unwrap().is_finished()
    }

    /// Wait for the worker and return its result after its sockets have been closed.
    pub fn wait(mut self) -> io::Result<()> {
        join_worker(self.worker.take().unwrap())
    }
}

impl Drop for RelayHandle {
    fn drop(&mut self) {
        if self.worker.is_some() {
            let _ = self.request_stop();
        }
    }
}

/// Start a relay worker and return once the listener is bound and registered.
/// The host owns signal handling, logging setup and Android session management.
/// Dual-stack startup reports [`io::ErrorKind::Unsupported`] if the TCP or UDP
/// IPv6 loopback probe fails. End-to-end IPv6 connectivity is checked by the host.
pub fn start_relay(config: RelayConfig) -> io::Result<RelayHandle> {
    if config.ip_mode == IpMode::DualStack {
        let loopback = (Ipv6Addr::LOCALHOST, 0);
        TcpListener::bind(loopback).map_err(|err| unavailable_ipv6("TCP", err))?;
        UdpSocket::bind(loopback).map_err(|err| unavailable_ipv6("UDP", err))?;
    }
    let poller = Arc::new(Poller::new()?);
    let stop = RelayStopHandle::new(&poller);
    let worker_stop = stop.clone();
    let (ready_tx, ready_rx) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("gnirehtet-relay".into())
        .spawn(move || {
            let relay = Relay::bind(config, poller)?;
            let address = relay.local_addr()?;
            if ready_tx.send(address).is_ok() {
                relay.run(&worker_stop)
            } else {
                Ok(())
            }
        })?;
    match ready_rx.recv() {
        Ok(address) => Ok(RelayHandle {
            address,
            ip_mode: config.ip_mode,
            stop,
            worker: Some(worker),
        }),
        Err(_) => {
            join_worker(worker)?;
            Err(io::Error::new(
                io::ErrorKind::Other,
                "relay worker exited before reporting its address",
            ))
        }
    }
}

fn unavailable_ipv6(protocol: &str, error: io::Error) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("host IPv6 {} loopback is unavailable: {}", protocol, error),
    )
}

fn join_worker(worker: JoinHandle<io::Result<()>>) -> io::Result<()> {
    worker.join().unwrap_or_else(|panic| {
        let message = panic
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("unknown reason");
        Err(io::Error::new(
            io::ErrorKind::Other,
            format!("relay worker panicked: {}", message),
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_preserves_worker_io_errors() {
        let poller = Arc::new(Poller::new().unwrap());
        let handle = RelayHandle {
            address: SocketAddr::from(([127, 0, 0, 1], 0)),
            ip_mode: IpMode::Ipv4Only,
            stop: RelayStopHandle::new(&poller),
            worker: Some(thread::spawn(
                || Err(io::ErrorKind::PermissionDenied.into()),
            )),
        };
        let error = handle.wait().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
}
