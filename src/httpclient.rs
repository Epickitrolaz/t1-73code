//! Minimal HTTP/1.1 client for talking to the local server from the CLI.
//!
//! The server is always plain HTTP on loopback for CLI commands, so this avoids
//! pulling a TLS stack (and its memory cost) into the binary.

use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

pub struct LocalClient {
    addr: SocketAddr,
    host_header: String,
    token: String,
}

impl LocalClient {
    pub fn new(host: &str, port: u16, token: &str) -> Result<Self> {
        let connect_host = if host == "0.0.0.0" || host == "::" {
            "127.0.0.1"
        } else {
            host
        };
        let addr: SocketAddr = format!("{connect_host}:{port}")
            .parse()
            .with_context(|| format!("invalid server address {connect_host}:{port}"))?;
        Ok(Self {
            addr,
            host_header: format!("{connect_host}:{port}"),
            token: token.to_string(),
        })
    }

    pub fn request(&self, method: &str, path: &str, body: Option<&Value>) -> Result<(u16, Value)> {
        let body_text = body
            .map(|b| serde_json::to_string(b))
            .transpose()?
            .unwrap_or_default();
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.host_header,
            self.token,
            body_text.len()
        );
        request.push_str(&body_text);

        let mut stream = TcpStream::connect_timeout(&self.addr, Duration::from_secs(3))
            .with_context(|| format!("connect to {}", self.addr))?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        stream.write_all(request.as_bytes())?;
        stream.flush()?;

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw)?;
        let text = String::from_utf8_lossy(&raw);
        let (head, body) = text
            .split_once("\r\n\r\n")
            .ok_or_else(|| anyhow!("malformed HTTP response"))?;
        let status: u16 = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .ok_or_else(|| anyhow!("missing HTTP status"))?;
        let value = if body.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str(body).unwrap_or_else(|_| Value::String(body.to_string()))
        };
        Ok((status, value))
    }

    pub fn get(&self, path: &str) -> Result<(u16, Value)> {
        self.request("GET", path, None)
    }

    pub fn post(&self, path: &str, body: &Value) -> Result<(u16, Value)> {
        self.request("POST", path, Some(body))
    }

    pub fn delete(&self, path: &str) -> Result<(u16, Value)> {
        self.request("DELETE", path, None)
    }
}
