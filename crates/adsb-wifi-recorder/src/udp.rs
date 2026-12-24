//! The UDP source: one datagram is one event.

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::thread;

use adsb_recorder_core::record::{Direction, Level, Payload};
use adsb_recorder_core::session::{Sink, StopFlag};

use crate::{POLL, is_timeout};

/// No UDP datagram is longer than this.
const LARGEST_DATAGRAM: usize = 65_535;

/// Opens the port. The error says in plain words what to do.
pub(crate) fn bind(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind(address).map_err(|error| {
        let port = address.port();
        let text = if error.kind() == io::ErrorKind::AddrInUse {
            format!(
                "cannot listen on UDP port {port}: it is in use, probably by an EFB app or \
                 a second recorder. Close that one, then start again"
            )
        } else {
            format!(
                "cannot listen on UDP port {port} of {}: {error}",
                address.ip()
            )
        };
        io::Error::new(error.kind(), text)
    })?;
    socket.set_read_timeout(Some(POLL))?;
    Ok(socket)
}

/// Records each datagram until the stop flag is set.
pub(crate) fn listen(socket: &UdpSocket, src: &str, sink: &Sink, stop: &StopFlag) {
    let mut buffer = vec![0; LARGEST_DATAGRAM];
    while !stop.is_stopped() {
        match socket.recv_from(&mut buffer) {
            Ok((length, peer)) => sink.event(
                src,
                Direction::In,
                Some(peer.to_string()),
                Payload::Bytes(buffer[..length].to_vec()),
            ),
            Err(error) if is_timeout(&error) => {}
            Err(error) => {
                sink.note(Level::Warn, Some(src), format!("cannot receive: {error}"));
                // An error that stays must not become a busy loop.
                thread::sleep(POLL);
            }
        }
    }
}
