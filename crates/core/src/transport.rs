//! The WebSocket to the brain, and an in-memory pair for tests.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::{Message, WebSocket};

use crate::protocol::SESSION_PATH;

#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Text(String),
    Closed(String),
}

pub trait Transport {
    fn send_text(&mut self, text: String) -> Result<(), String>;
    fn send_binary(&mut self, bytes: Vec<u8>) -> Result<(), String>;
    /// None when nothing arrived within `timeout`.
    fn recv(&mut self, timeout: Duration) -> Result<Option<Incoming>, String>;
}

pub struct WsTransport {
    ws: WebSocket<TcpStream>,
    /// This end hung up.
    left: Arc<AtomicBool>,
}

impl WsTransport {
    /// The brain only ever listens on this machine, so only a port is needed.
    pub fn connect(port: u16, token: &str, timeout: Duration) -> Result<Self, String> {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let stream = TcpStream::connect_timeout(&addr, timeout)
            .map_err(|e| format!("cannot reach the brain: {e}"))?;
        stream.set_nodelay(true).ok();
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(Some(timeout))
            .map_err(|e| e.to_string())?;
        let mut request = format!("ws://{addr}{SESSION_PATH}")
            .into_client_request()
            .map_err(|e| format!("bad brain address: {e}"))?;
        let mut auth =
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| "bad brain token")?;
        auth.set_sensitive(true);
        request.headers_mut().insert("Authorization", auth);
        let (ws, _) = tungstenite::client::client(request, stream)
            .map_err(|e| format!("handshake failed: {e}"))?;
        Ok(WsTransport {
            ws,
            left: Arc::default(),
        })
    }

    /// For noticing in the middle of a long step that the brain is gone: the
    /// connection, and whether it was this end that closed it.
    pub fn line(&self) -> std::io::Result<(TcpStream, Arc<AtomicBool>)> {
        Ok((self.ws.get_ref().try_clone()?, self.left.clone()))
    }
}

impl Drop for WsTransport {
    fn drop(&mut self) {
        self.left.store(true, Ordering::SeqCst);
        self.ws.get_ref().shutdown(Shutdown::Both).ok();
    }
}

impl Transport for WsTransport {
    fn send_text(&mut self, text: String) -> Result<(), String> {
        self.ws.send(Message::text(text)).map_err(|e| e.to_string())
    }

    fn send_binary(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        self.ws
            .send(Message::binary(bytes))
            .map_err(|e| e.to_string())
    }

    fn recv(&mut self, timeout: Duration) -> Result<Option<Incoming>, String> {
        self.ws
            .get_mut()
            .set_read_timeout(Some(timeout.max(Duration::from_millis(1))))
            .map_err(|e| e.to_string())?;
        loop {
            return match self.ws.read() {
                Ok(Message::Text(t)) => Ok(Some(Incoming::Text(t.as_str().to_string()))),
                Ok(Message::Close(reason)) => Ok(Some(Incoming::Closed(
                    reason
                        .map(|r| r.reason.as_str().to_string())
                        .unwrap_or_default(),
                ))),
                Ok(_) => continue,
                Err(tungstenite::Error::Io(e))
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    Ok(None)
                }
                Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                    Ok(Some(Incoming::Closed(String::new())))
                }
                Err(e) => Err(e.to_string()),
            };
        }
    }
}

/// One end of an in-memory connection.
pub struct MemTransport {
    tx: Sender<Message>,
    rx: Receiver<Message>,
}

pub fn mem_pair() -> (MemTransport, MemTransport) {
    let (a_tx, a_rx) = channel();
    let (b_tx, b_rx) = channel();
    (
        MemTransport { tx: a_tx, rx: b_rx },
        MemTransport { tx: b_tx, rx: a_rx },
    )
}

impl MemTransport {
    pub fn next(&mut self, timeout: Duration) -> Option<Message> {
        self.rx.recv_timeout(timeout).ok()
    }
}

impl Transport for MemTransport {
    fn send_text(&mut self, text: String) -> Result<(), String> {
        self.tx
            .send(Message::text(text))
            .map_err(|_| "peer gone".into())
    }

    fn send_binary(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        self.tx
            .send(Message::binary(bytes))
            .map_err(|_| "peer gone".into())
    }

    fn recv(&mut self, timeout: Duration) -> Result<Option<Incoming>, String> {
        match self.rx.recv_timeout(timeout) {
            Ok(Message::Text(t)) => Ok(Some(Incoming::Text(t.as_str().to_string()))),
            Ok(_) | Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Ok(Some(Incoming::Closed(String::new()))),
        }
    }
}
