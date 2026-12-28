use std::io::{Read, Write};
use studio_glacier::egress_client::connect_loopback;

pub const MAX_BODY: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

// Security invariant: a response is accepted only with a single numeric Content-Length that matches the body exactly; chunked, missing, duplicated or short frames are rejected rather than guessed.
pub fn parse_response(raw: &[u8]) -> Result<HttpResponse, &'static str> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("http_no_header_end")?;
    let head = std::str::from_utf8(&raw[..split]).map_err(|_| "http_header_not_utf8")?;
    let body = &raw[split + 4..];
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or("http_no_status")?;
    let mut parts = status_line.splitn(3, ' ');
    if !parts.next().unwrap_or("").starts_with("HTTP/1.") {
        return Err("http_bad_status_line");
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or("http_bad_status_line")?;
    let mut length: Option<usize> = None;
    for l in lines {
        let (k, v) = l.split_once(':').ok_or("http_bad_header")?;
        let k = k.trim().to_ascii_lowercase();
        if k == "transfer-encoding" {
            return Err("http_chunked_refused");
        }
        if k == "content-length" {
            if length.is_some() {
                return Err("http_duplicate_content_length");
            }
            let n: usize = v.trim().parse().map_err(|_| "http_bad_content_length")?;
            if n > MAX_BODY {
                return Err("http_body_too_large");
            }
            length = Some(n);
        }
    }
    let n = length.ok_or("http_missing_content_length")?;
    if body.len() != n {
        return Err("http_content_length_mismatch");
    }
    Ok(HttpResponse {
        status,
        body: body.to_vec(),
    })
}

fn loopback_port(url: &str) -> Result<u16, &'static str> {
    let rest = url
        .strip_prefix("http://127.0.0.1:")
        .ok_or("url_not_loopback")?;
    rest.trim_end_matches('/')
        .parse()
        .map_err(|_| "url_bad_port")
}

// RATIONALE: a tiny HTTP/1.1 client with Connection: close keeps the shell free of an HTTP stack and lets it read exactly Content-Length bytes.
pub fn request(
    url: &str,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&str>,
) -> Result<HttpResponse, &'static str> {
    let port = loopback_port(url)?;
    let mut s = connect_loopback(port).map_err(|_| "http_connect_failed")?;
    let payload = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    s.write_all(req.as_bytes())
        .map_err(|_| "http_write_failed")?;
    let mut raw = Vec::new();
    s.take((MAX_BODY + 16 * 1024) as u64)
        .read_to_end(&mut raw)
        .map_err(|_| "http_read_failed")?;
    parse_response(&raw)
}
