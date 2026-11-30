use super::{HttpRequest, HttpResponse, NetworkError};
use core::str;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};

const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
type HeaderList = Vec<(String, String)>;
type ParsedHead = (u16, HeaderList);

pub(super) fn send_http(req: &HttpRequest) -> Result<HttpResponse, NetworkError> {
    let addr = resolve_socket_addr(req.authority(), req.scheme().default_port())?;
    let mut stream =
        TcpStream::connect_timeout(&addr, req.timeout()).map_err(|err| NetworkError::Connect {
            authority: req.authority().to_owned(),
            message: err.to_string(),
        })?;
    stream
        .set_read_timeout(Some(req.timeout()))
        .map_err(|err| NetworkError::Io {
            message: err.to_string(),
        })?;
    stream
        .set_write_timeout(Some(req.timeout()))
        .map_err(|err| NetworkError::Io {
            message: err.to_string(),
        })?;
    let wire = format_http_request(req);
    stream
        .write_all(wire.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|err| NetworkError::Io {
            message: err.to_string(),
        })?;
    let raw = read_bounded(&mut stream, MAX_RESPONSE_BYTES)?;
    parse_http_response(&raw)
}

fn resolve_socket_addr(authority: &str, default_port: u16) -> Result<SocketAddr, NetworkError> {
    let target = if has_explicit_port(authority) {
        authority.to_owned()
    } else {
        format!("{authority}:{default_port}")
    };
    let mut iter = target
        .to_socket_addrs()
        .map_err(|err| NetworkError::Connect {
            authority: authority.to_owned(),
            message: err.to_string(),
        })?;
    iter.next().ok_or_else(|| NetworkError::Connect {
        authority: authority.to_owned(),
        message: String::from("no socket addresses resolved"),
    })
}

fn has_explicit_port(authority: &str) -> bool {
    authority.strip_prefix('[').map_or_else(
        || authority.contains(':'),
        |after| {
            after
                .split_once(']')
                .is_some_and(|(_, tail)| tail.starts_with(':'))
        },
    )
}

fn format_http_request(req: &HttpRequest) -> String {
    let mut out = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        req.method().as_str(),
        req.path(),
        req.authority()
    );
    let mut has_content_length = false;
    for (name, value) in req.headers() {
        if name.eq_ignore_ascii_case("host") || name.eq_ignore_ascii_case("connection") {
            continue;
        }
        if name.eq_ignore_ascii_case("content-length") {
            has_content_length = true;
        }
        out.push_str(name);
        out.push_str(": ");
        out.push_str(value);
        out.push_str("\r\n");
    }
    if let Some(body) = req.body()
        && !has_content_length
    {
        out.push_str("Content-Length: ");
        out.push_str(&body.len().to_string());
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    if let Some(body) = req.body() {
        out.push_str(body);
    }
    out
}

fn read_bounded(stream: &mut impl Read, limit: usize) -> Result<Vec<u8>, NetworkError> {
    let mut out = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let n = stream.read(&mut chunk).map_err(|err| NetworkError::Io {
            message: err.to_string(),
        })?;
        if n == 0 {
            return Ok(out);
        }
        let next_len = out.len().saturating_add(n);
        if next_len > limit {
            return Err(NetworkError::ResponseTooLarge { limit_bytes: limit });
        }
        if let Some(slice) = chunk.get(..n) {
            out.extend_from_slice(slice);
        }
    }
}

fn parse_http_response(raw: &[u8]) -> Result<HttpResponse, NetworkError> {
    let Some(split) = find_header_end(raw) else {
        return Err(NetworkError::InvalidResponse {
            message: String::from("missing HTTP header terminator"),
        });
    };
    let head_bytes = raw
        .get(..split)
        .ok_or_else(|| NetworkError::InvalidResponse {
            message: String::from("invalid response header slice"),
        })?;
    let body_start = split.saturating_add(4);
    let body_bytes = raw
        .get(body_start..)
        .ok_or_else(|| NetworkError::InvalidResponse {
            message: String::from("invalid response body slice"),
        })?;
    let head_str = str::from_utf8(head_bytes).map_err(|_utf8| NetworkError::InvalidResponse {
        message: String::from("non-UTF-8 HTTP response headers"),
    })?;
    let (status, headers) = parse_status_and_headers(head_str)?;
    let decoded_body = decode_body(&headers, body_bytes)?;
    Ok(HttpResponse::new(status, headers, decoded_body))
}

fn find_header_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_status_and_headers(head: &str) -> Result<ParsedHead, NetworkError> {
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or_else(|| NetworkError::InvalidResponse {
        message: String::from("empty HTTP response"),
    })?;
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(NetworkError::InvalidResponse {
            message: format!("unsupported HTTP version {version:?}"),
        });
    }
    let code_str = parts.next().ok_or_else(|| NetworkError::InvalidResponse {
        message: String::from("missing HTTP status code"),
    })?;
    let status = code_str
        .parse::<u16>()
        .map_err(|_parse| NetworkError::InvalidResponse {
            message: format!("invalid HTTP status code {code_str:?}"),
        })?;
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(NetworkError::InvalidResponse {
                message: format!("malformed header line {line:?}"),
            });
        };
        headers.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    Ok((status, headers))
}

fn decode_body(headers: &[(String, String)], body_bytes: &[u8]) -> Result<String, NetworkError> {
    let is_chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });
    let bytes = if is_chunked {
        decode_chunked(body_bytes)?
    } else {
        body_bytes.to_vec()
    };
    String::from_utf8(bytes).map_err(|_utf8| NetworkError::InvalidResponse {
        message: String::from("non-UTF-8 HTTP response body"),
    })
}

fn parse_chunk_size(rest: &[u8]) -> Result<(usize, usize), NetworkError> {
    let line_end = rest.windows(2).position(|w| w == b"\r\n").ok_or_else(|| {
        NetworkError::InvalidResponse {
            message: String::from("missing chunk size CRLF"),
        }
    })?;
    let size_bytes = rest
        .get(..line_end)
        .ok_or_else(|| NetworkError::InvalidResponse {
            message: String::from("invalid chunk size slice"),
        })?;
    let size_str = str::from_utf8(size_bytes)
        .map_err(|_utf8| NetworkError::InvalidResponse {
            message: String::from("non-UTF-8 chunk size"),
        })?
        .split(';')
        .next()
        .unwrap_or("")
        .trim();
    let size =
        usize::from_str_radix(size_str, 16).map_err(|_parse| NetworkError::InvalidResponse {
            message: format!("invalid hex chunk size {size_str:?}"),
        })?;
    Ok((size, line_end))
}

fn decode_chunked(raw: &[u8]) -> Result<Vec<u8>, NetworkError> {
    let mut out = Vec::new();
    let mut pos: usize = 0;
    loop {
        let rest = raw
            .get(pos..)
            .ok_or_else(|| NetworkError::InvalidResponse {
                message: String::from("truncated chunked body"),
            })?;
        let (size, line_end) = parse_chunk_size(rest)?;
        let data_start = pos
            .checked_add(line_end)
            .and_then(|v| v.checked_add(2))
            .ok_or_else(|| NetworkError::InvalidResponse {
                message: String::from("chunk offset overflow"),
            })?;
        if size == 0 {
            return Ok(out);
        }
        let data_end =
            data_start
                .checked_add(size)
                .ok_or_else(|| NetworkError::InvalidResponse {
                    message: String::from("chunk length overflow"),
                })?;
        let chunk = raw
            .get(data_start..data_end)
            .ok_or_else(|| NetworkError::InvalidResponse {
                message: String::from("truncated chunk payload"),
            })?;
        out.extend_from_slice(chunk);
        pos = data_end
            .checked_add(2)
            .ok_or_else(|| NetworkError::InvalidResponse {
                message: String::from("chunk trailer overflow"),
            })?;
    }
}
