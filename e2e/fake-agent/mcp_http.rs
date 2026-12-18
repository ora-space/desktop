//! HTTP response framing for the fake ACP Agent's loopback MCP calls.

use serde_json::Value;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// Opens one loopback MCP transaction and consumes its declared HTTP response body.
pub(super) fn post_mcp(endpoint: &str, message: &Value) -> io::Result<Value> {
    let rest = endpoint
        .strip_prefix("http://")
        .ok_or_else(|| io::Error::other("not an HTTP endpoint"))?;
    let (authority, path) = rest
        .split_once('/')
        .ok_or_else(|| io::Error::other("missing HTTP path"))?;
    let address = authority.parse::<SocketAddr>().map_err(io::Error::other)?;
    if !address.ip().is_loopback() {
        return Err(io::Error::other("expected the host loopback MCP endpoint"));
    }
    let timeout = Duration::from_secs(5);
    let mut stream = TcpStream::connect_timeout(&address, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let payload = message.to_string();
    let request = format!(
        "POST /{path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(request.as_bytes())?;
    read_response(BufReader::new(stream))
}

/// Consumes the complete framed message without waiting for the peer to close the socket.
fn read_response(mut reader: impl BufRead) -> io::Result<Value> {
    let mut line = String::new();
    reader.read_line(&mut line)?;
    if !line.starts_with("HTTP/1.1 200 ") {
        return Err(io::Error::other(format!(
            "unexpected HTTP status: {}",
            line.trim()
        )));
    }
    let mut length = None;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "incomplete HTTP response headers",
            ));
        }
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = Some(value.trim().parse::<usize>().map_err(io::Error::other)?);
        }
    }
    let length = length.ok_or_else(|| io::Error::other("missing HTTP Content-Length"))?;
    if length > 64 * 1024 {
        return Err(io::Error::other("MCP response exceeds fixture limit"));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::TcpListener;
    use std::sync::mpsc;

    /// The caller receives a complete response before the server ends the TCP connection.
    #[test]
    fn framed_response_does_not_wait_for_connection_close() -> Result<(), Box<dyn std::error::Error>>
    {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let endpoint = format!("http://{}/mcp/test", listener.local_addr()?);
        let (release, wait) = mpsc::channel();
        let server = std::thread::spawn(move || -> io::Result<()> {
            let (mut stream, _) = listener.accept()?;
            let mut reader = BufReader::new(stream.try_clone()?);
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line)? == 0 || line == "\r\n" {
                    break;
                }
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}")?;
            // A busy peer can defer closure even after the response is already available.
            let _ = wait.recv_timeout(Duration::from_secs(8));
            Ok(())
        });
        let (send, result) = mpsc::channel();
        let client = std::thread::spawn(move || {
            let _ = send.send(post_mcp(&endpoint, &json!({"method":"initialize"})));
        });
        let observed = result.recv_timeout(Duration::from_secs(3));
        let _ = release.send(());
        client.join().map_err(|_| "client thread panicked")?;
        server.join().map_err(|_| "server thread panicked")??;
        assert_eq!(observed??, json!({"ok":true}));
        Ok(())
    }

    /// A body shorter than the peer declares cannot be accepted as a verdict response.
    #[test]
    fn rejects_truncated_http_body() {
        let input = b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\n\r\n{\"ok\":true}";
        assert!(read_response(&input[..]).is_err());
    }
}
