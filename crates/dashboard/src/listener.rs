//! Answers one request per connection, on loopback only. Every connection has limits, so
//! that no browser or stuck program can keep the page's memory or its places for long.

use std::future::Future;
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::{Instant, sleep, timeout, timeout_at};

use crate::http::{Content, MAX_HEAD, Request, Route, Status, parse, response_head};

/// What a connection may use. The size of a request head has its own limit,
/// [`MAX_HEAD`].
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// How many connections are served at once. More wait until one ends.
    pub connections: usize,
    /// The time to send the whole request head, from when the connection gets its place.
    pub head: Duration,
    /// The time in which a reader must take some of the reply.
    pub idle: Duration,
    /// The time for the whole reply, however steadily it is read.
    pub reply: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: 32,
            head: Duration::from_secs(5),
            idle: Duration::from_secs(10),
            reply: Duration::from_secs(5 * 60),
        }
    }
}

/// How long input is still read and discarded after the reply.
const DRAIN: Duration = Duration::from_secs(1);

/// The system's send buffer for a connection, in bytes. The system reports room in it only
/// when a good part of it is empty. Its usual size grows to some MiB, and a slow reader can
/// need more than the idle limit to empty that far.
const SEND_BUFFER: u32 = 64 * 1024;

/// Connections that wait in the system for a place.
const BACKLOG: u32 = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: Status,
    pub content: Content,
    /// Shared, so that many readers of a long page hold one copy.
    pub body: Arc<str>,
}

impl Reply {
    fn refusal(status: Status) -> Self {
        Self {
            status,
            content: Content::Text,
            body: format!("{}\n", status.line()).into(),
        }
    }
}

pub struct Listener {
    listener: TcpListener,
    addr: SocketAddr,
    limits: Limits,
}

impl Listener {
    /// Listens on `addr`. Any address but a loopback one is refused before it is bound.
    pub async fn bind(addr: SocketAddr, limits: Limits) -> io::Result<Self> {
        if !addr.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a loopback address",
            ));
        }
        let socket = match addr {
            SocketAddr::V4(_) => TcpSocket::new_v4()?,
            SocketAddr::V6(_) => TcpSocket::new_v6()?,
        };
        // On Windows this would let a second program take the port.
        #[cfg(unix)]
        socket.set_reuseaddr(true)?;
        // Each connection gets the size from the listener.
        socket.set_send_buffer_size(SEND_BUFFER)?;
        socket.bind(addr)?;
        let listener = socket.listen(BACKLOG)?;
        let addr = listener.local_addr()?;
        Ok(Self {
            listener,
            addr,
            limits,
        })
    }

    /// The bound address, with the port the system chose if port 0 was asked for.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Answers with what `pages` gives for each route, until the future is dropped.
    pub async fn serve<P, F>(self, pages: P)
    where
        P: Fn(Route) -> F + Send + Sync + 'static,
        F: Future<Output = Reply> + Send,
    {
        let places = Arc::new(Semaphore::new(self.limits.connections));
        let pages = Arc::new(pages);
        while let Ok(place) = Arc::clone(&places).acquire_owned().await {
            match self.listener.accept().await {
                Ok((stream, _)) => {
                    let (listen, limits, pages) = (self.addr.ip(), self.limits, Arc::clone(&pages));
                    tokio::spawn(async move {
                        connection(stream, listen, limits, &*pages).await;
                        drop(place);
                    });
                }
                // Most often no file is left for the connection, and it stays in the queue.
                Err(e) => {
                    let _ = writeln!(io::stderr(), "harbormaster-dashboard: accept failed: {e}");
                    sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }
}

async fn connection<F: Future<Output = Reply>>(
    mut stream: TcpStream,
    listen: IpAddr,
    limits: Limits,
    pages: &impl Fn(Route) -> F,
) {
    let mut head = Vec::new();
    let Some(request) = read_request(&mut stream, &mut head, listen, limits.head).await else {
        return;
    };
    let reply = match request {
        Ok(request) => pages(request.route).await,
        Err(status) => Reply::refusal(status),
    };
    let with_body = !head.starts_with(b"HEAD ");
    let sending = send_reply(&mut stream, &reply, with_body, limits.idle);
    if !matches!(timeout(limits.reply, sending).await, Ok(Ok(()))) {
        // Discards what the system still holds for a reader that does not take it.
        let _ = stream.set_zero_linger();
        return;
    }
    // Dropping a socket with unread input resets it, which can lose the reply.
    let _ = timeout(DRAIN, tokio::io::copy(&mut stream, &mut tokio::io::sink())).await;
}

/// Reads a request into `head`. `None` means there is nobody to answer: the peer sent
/// nothing, as a browser does on a connection it opens in advance, or is gone.
async fn read_request(
    stream: &mut TcpStream,
    head: &mut Vec<u8>,
    listen: IpAddr,
    limit: Duration,
) -> Option<Result<Request, Status>> {
    let deadline = Instant::now() + limit;
    loop {
        let room = MAX_HEAD.saturating_sub(head.len());
        let mut next = (&mut *stream).take(room as u64);
        match timeout_at(deadline, next.read_buf(head)).await {
            Ok(Err(_)) => return None,
            Err(_) | Ok(Ok(0)) if head.is_empty() => return None,
            Err(_) => return Some(Err(Status::RequestTimeout)),
            Ok(Ok(0)) => return Some(Err(Status::BadRequest)),
            Ok(Ok(_)) => {}
        }
        if let Some(request) = parse(head, listen).transpose() {
            return Some(request);
        }
    }
}

async fn send_reply(
    stream: &mut TcpStream,
    reply: &Reply,
    with_body: bool,
    idle: Duration,
) -> io::Result<()> {
    let head = response_head(reply.status, reply.content, reply.body.len());
    send(stream, head.as_bytes(), idle).await?;
    if with_body {
        send(stream, reply.body.as_bytes(), idle).await?;
    }
    timeout(idle, stream.shutdown()).await?
}

/// Sends in pieces: Windows copies a whole write at once, however small the send buffer.
async fn send(stream: &mut TcpStream, bytes: &[u8], idle: Duration) -> io::Result<()> {
    for mut piece in bytes.chunks(SEND_BUFFER as usize) {
        while !piece.is_empty() {
            let sent = timeout(idle, stream.write(piece)).await??;
            piece = &piece[sent..];
        }
    }
    Ok(())
}
