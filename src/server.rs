//! Persistent server holding the RFCOMM link open to the Timebox Evo.
//!
//! The Evo displays its Bluetooth logo whenever no SPP client is connected, so a
//! one-shot CLI closes the link and loses the current view. `serve` keeps a single
//! `Divoom` connection alive and exposes local commands over a Unix socket (or TCP
//! on 127.0.0.1). One line per command, response is `OK` or `ERR <message>`.

use crate::device::Divoom;
use anyhow::{anyhow, Context, Result};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};

pub const TCP_PREFIX: &str = "tcp://";
const POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    #[cfg(unix)]
    Unix(PathBuf),
    Tcp(String),
}

pub fn default_socket_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("timebox-evo.sock");
        }
    }
    PathBuf::from("/tmp/timebox-evo.sock")
}

pub fn parse_endpoint(s: &str) -> Endpoint {
    if let Some(addr) = s.strip_prefix(TCP_PREFIX) {
        Endpoint::Tcp(addr.to_string())
    } else {
        #[cfg(unix)]
        {
            Endpoint::Unix(PathBuf::from(s))
        }
        #[cfg(not(unix))]
        {
            Endpoint::Tcp(s.to_string())
        }
    }
}

impl Endpoint {
    pub fn display(&self) -> String {
        match self {
            #[cfg(unix)]
            Endpoint::Unix(path) => path.display().to_string(),
            Endpoint::Tcp(addr) => format!("{TCP_PREFIX}{addr}"),
        }
    }

    pub fn default_unix() -> Self {
        #[cfg(unix)]
        {
            Endpoint::Unix(default_socket_path())
        }
        #[cfg(not(unix))]
        {
            Endpoint::Tcp("127.0.0.1:7777".to_string())
        }
    }

    /// Only Unix sockets are auto-detected by the CLI; TCP needs an explicit `--socket`.
    pub fn auto_detected() -> Option<Self> {
        #[cfg(unix)]
        {
            let path = default_socket_path();
            if path.exists() {
                return Some(Endpoint::Unix(path));
            }
        }
        None
    }
}

enum Listener {
    #[cfg(unix)]
    Unix(UnixListener),
    Tcp(TcpListener),
}

enum Client {
    #[cfg(unix)]
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl Client {
    fn set_timeout(&self, timeout: Option<Duration>) -> Result<()> {
        match self {
            #[cfg(unix)]
            Client::Unix(s) => s.set_read_timeout(timeout).context("unix socket timeout"),
            Client::Tcp(s) => s.set_read_timeout(timeout).context("tcp socket timeout"),
        }
    }
}

impl Read for Client {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Client::Unix(s) => s.read(buf),
            Client::Tcp(s) => s.read(buf),
        }
    }
}

impl Write for Client {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Client::Unix(s) => s.write(buf),
            Client::Tcp(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Client::Unix(s) => s.flush(),
            Client::Tcp(s) => s.flush(),
        }
    }
}

impl Listener {
    fn bind(endpoint: &Endpoint) -> Result<Self> {
        match endpoint {
            #[cfg(unix)]
            Endpoint::Unix(path) => {
                if path.exists() {
                    // A live server is already bound to this path; a stale file can be removed.
                    if UnixStream::connect(path).is_ok() {
                        return Err(anyhow!(
                            "a timebox-evo server is already listening on {}",
                            path.display()
                        ));
                    }
                    std::fs::remove_file(path)
                        .with_context(|| format!("removing stale socket {}", path.display()))?;
                }
                let listener = UnixListener::bind(path)
                    .with_context(|| format!("binding unix socket {}", path.display()))?;
                listener.set_nonblocking(true)?;
                Ok(Listener::Unix(listener))
            }
            Endpoint::Tcp(addr) => {
                let listener = TcpListener::bind(addr)
                    .with_context(|| format!("binding tcp socket {addr}"))?;
                listener.set_nonblocking(true)?;
                Ok(Listener::Tcp(listener))
            }
        }
    }

    fn accept(&self) -> io::Result<Option<Client>> {
        match self {
            #[cfg(unix)]
            Listener::Unix(l) => match l.accept() {
                Ok((stream, _)) => Ok(Some(Client::Unix(stream))),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
                Err(e) => Err(e),
            },
            Listener::Tcp(l) => match l.accept() {
                Ok((stream, _)) => Ok(Some(Client::Tcp(stream))),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
                Err(e) => Err(e),
            },
        }
    }
}

fn connect(endpoint: &Endpoint) -> Result<Client> {
    match endpoint {
        #[cfg(unix)]
        Endpoint::Unix(path) => UnixStream::connect(path)
            .map(Client::Unix)
            .with_context(|| format!("connecting to server socket {}", path.display())),
        Endpoint::Tcp(addr) => TcpStream::connect(addr)
            .map(Client::Tcp)
            .with_context(|| format!("connecting to server tcp {addr}")),
    }
}

/// Send a single line command to a running server and return its response line.
pub fn send_command(endpoint: &Endpoint, line: &str, timeout: Duration) -> Result<String> {
    let client = connect(endpoint)?;
    client.set_timeout(Some(timeout))?;
    let mut writer = client;
    writeln!(writer, "{}", line.trim())?;
    writer.flush()?;
    let mut response = String::new();
    BufReader::new(writer).read_line(&mut response)?;
    Ok(response.trim_end().to_string())
}

/// Serve commands until terminated, keeping `dev` connected and reconnecting on link loss.
///
/// `parse` validates a command line (usage errors never trigger a reconnect); `handle`
/// executes the parsed command on the persistent connection and returns the response body.
pub fn serve<C, P, H, F>(
    endpoint: &Endpoint,
    mut dev: Divoom,
    timeout: Duration,
    keepalive: Duration,
    mut reconnect: F,
    parse: P,
    mut handle: H,
) -> Result<()>
where
    F: FnMut() -> Result<Divoom>,
    P: Fn(&str) -> Result<C>,
    H: FnMut(&mut Divoom, C) -> Result<String>,
{
    let listener = Listener::bind(endpoint)?;
    eprintln!(
        "listening on {} (timeout {:?}, keepalive {:?})",
        endpoint.display(),
        timeout,
        keepalive
    );

    let mut last_ping = Instant::now();
    loop {
        match listener.accept() {
            Ok(Some(mut client)) => {
                let _ = client.set_timeout(Some(timeout));
                let mut line = String::new();
                let read = BufReader::new(&mut client).read_line(&mut line);
                let response = match read {
                    Ok(0) | Err(_) => "ERR empty command".to_string(),
                    Ok(_) => match parse(line.trim()) {
                        Err(err) => format!("ERR {err:#}"),
                        Ok(command) => match handle(&mut dev, command) {
                            Ok(body) => format!("OK {body}"),
                            Err(err) => {
                                // The command was valid but the Bluetooth link may have dropped:
                                // reconnect once and retry.
                                eprintln!("command failed ({err}), reconnecting...");
                                match reconnect() {
                                    Ok(mut fresh) => {
                                        match parse(line.trim())
                                            .and_then(|cmd| handle(&mut fresh, cmd))
                                        {
                                            Ok(body) => {
                                                dev = fresh;
                                                format!("OK {body}")
                                            }
                                            Err(retry_err) => format!("ERR {retry_err:#}"),
                                        }
                                    }
                                    Err(retry_err) => format!("ERR {retry_err:#}"),
                                }
                            }
                        },
                    },
                };
                let _ = writeln!(client, "{response}");
                let _ = client.flush();
            }
            Ok(None) => std::thread::sleep(POLL_INTERVAL),
            Err(err) => eprintln!("accept failed: {err}"),
        }

        if !keepalive.is_zero() && last_ping.elapsed() >= keepalive {
            last_ping = Instant::now();
            if dev.ping().is_err() {
                eprintln!("keep-alive failed, reconnecting...");
                dev = reconnect()?;
            }
        }
    }
}

/// Remove a stale Unix socket file on clean shutdown.
pub fn cleanup(endpoint: &Endpoint) {
    #[cfg(unix)]
    if let Endpoint::Unix(path) = endpoint {
        let _ = std::fs::remove_file(path);
    }
    #[cfg(not(unix))]
    let _ = endpoint;
}

/// Split a command line into arguments, supporting single/double quotes.
pub fn split_args(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in line.chars() {
        match (quote, c) {
            (Some(q), ch) if ch == q => quote = None,
            (Some(_), ch) => cur.push(ch),
            (None, '\'' | '"') => quote = Some(c),
            (None, ch) if ch.is_whitespace() => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            (None, ch) => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_parsing() {
        assert_eq!(
            parse_endpoint("tcp://127.0.0.1:7777"),
            Endpoint::Tcp("127.0.0.1:7777".into())
        );
        #[cfg(unix)]
        assert_eq!(
            parse_endpoint("/tmp/timebox-evo.sock"),
            Endpoint::Unix(PathBuf::from("/tmp/timebox-evo.sock"))
        );
    }

    #[test]
    fn quote_aware_split() {
        assert_eq!(split_args("channel clock"), ["channel", "clock"]);
        assert_eq!(
            split_args("raw --cmd 45 --payload \"04 00\""),
            ["raw", "--cmd", "45", "--payload", "04 00"]
        );
    }
}
