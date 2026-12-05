//! Buffered outgoing transport for a WASI HTTP 0.2.12 component.
use wasip2::{
  clocks::monotonic_clock::subscribe_duration,
  http::{
    outgoing_handler,
    types::{
      ErrorCode, Fields, HeaderError, IncomingBody, Method, OutgoingBody, OutgoingRequest, RequestOptions, Scheme, http_error_code,
    },
  },
  io::{
    poll::{Pollable, poll},
    streams::StreamError,
  },
};

const MAX_BODY: usize = 4 * 1024 * 1024;
const MAX_HEADER_COUNT: usize = 128;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const CHUNK: usize = 64 * 1024;

const FORBIDDEN_REQUEST_HEADERS: &[&str] = &[
  "host",
  "connection",
  "keep-alive",
  "proxy-connection",
  "proxy-authenticate",
  "proxy-authorization",
  "te",
  "trailer",
  "transfer-encoding",
  "upgrade",
];

fn is_valid_header_name(name: &str) -> bool {
  !name.is_empty()
    && name.bytes().all(|byte| {
      byte.is_ascii_alphanumeric()
        || matches!(
          byte,
          b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
        )
    })
}

fn is_valid_header_value(value: &[u8]) -> bool {
  value.iter().all(|&byte| byte == b'\t' || (byte >= 0x20 && byte != 0x7f))
}

fn is_forbidden_request_header(name: &str) -> bool {
  FORBIDDEN_REQUEST_HEADERS
    .iter()
    .any(|forbidden| name.eq_ignore_ascii_case(forbidden))
}

pub fn validate_request_headers(headers: &[(String, Vec<u8>)]) -> Result<(), Error> {
  if headers.len() > MAX_HEADER_COUNT {
    return Err(Error::RequestTooLarge);
  }
  let mut total_bytes: usize = 0;
  for (name, value) in headers {
    if !is_valid_header_name(name) || !is_valid_header_value(value) {
      return Err(Error::InvalidTarget);
    }
    if is_forbidden_request_header(name) {
      return Err(Error::CapabilityDenied);
    }
    total_bytes = total_bytes.saturating_add(name.len()).saturating_add(value.len());
    if total_bytes > MAX_HEADER_BYTES {
      return Err(Error::RequestTooLarge);
    }
  }
  Ok(())
}

/// The service configuration owns the origin. Handlers supply only an origin-form target.
pub struct Upstream<'a> {
  pub scheme: Scheme,
  pub authority: &'a str,
}

impl Upstream<'_> {
  pub fn request(&self, method: &Method, path: &str) -> Result<OutgoingRequest, Error> {
    self.request_with_headers(method, path, &[])
  }

  pub fn request_with_headers(&self, method: &Method, path: &str, headers: &[(String, Vec<u8>)]) -> Result<OutgoingRequest, Error> {
    if !path.starts_with('/')
      || path.starts_with("//")
      || path.contains(['#', '\\'])
      || path.bytes().any(|byte| byte <= 0x20 || byte == 0x7f)
    {
      return Err(Error::InvalidTarget);
    }
    validate_request_headers(headers)?;
    let fields = Fields::new();
    for (name, value) in headers {
      fields.append(name, value)?;
    }
    let request = OutgoingRequest::new(fields);
    request.set_scheme(Some(&self.scheme)).map_err(|_| Error::InvalidTarget)?;
    request.set_authority(Some(self.authority)).map_err(|_| Error::InvalidTarget)?;
    request.set_method(method).map_err(|_| Error::InvalidTarget)?;
    request.set_path_with_query(Some(path)).map_err(|_| Error::InvalidTarget)?;
    Ok(request)
  }
}

pub struct Response {
  pub status: u16,
  pub headers: Vec<(String, Vec<u8>)>,
  pub body: Vec<u8>,
}

#[derive(Debug)]
pub enum Error {
  Deadline,
  CapabilityDenied,
  RequestTooLarge,
  ResponseTooLarge,
  InvalidLimit,
  InvalidTarget,
  Transport(String),
}

impl From<ErrorCode> for Error {
  fn from(code: ErrorCode) -> Self {
    match code {
      ErrorCode::DnsTimeout
      | ErrorCode::ConnectionTimeout
      | ErrorCode::ConnectionReadTimeout
      | ErrorCode::ConnectionWriteTimeout
      | ErrorCode::HttpResponseTimeout => Self::Deadline,
      ErrorCode::HttpRequestDenied | ErrorCode::DestinationIpProhibited => Self::CapabilityDenied,
      ErrorCode::HttpRequestBodySize(_) => Self::RequestTooLarge,
      ErrorCode::HttpResponseBodySize(_) => Self::ResponseTooLarge,
      other => Self::Transport(format!("{other:?}")),
    }
  }
}

impl From<HeaderError> for Error {
  fn from(error: HeaderError) -> Self {
    match error {
      HeaderError::Forbidden => Self::CapabilityDenied,
      HeaderError::InvalidSyntax => Self::InvalidTarget,
      HeaderError::Immutable => Self::Transport("request headers immutable".into()),
    }
  }
}

impl From<StreamError> for Error {
  fn from(error: StreamError) -> Self {
    match error {
      StreamError::Closed => Self::Transport("output stream closed".into()),
      StreamError::LastOperationFailed(e) => http_error_code(&e).map_or_else(|| Self::Transport(e.to_debug_string()), Self::from),
    }
  }
}

fn wait_for(resource: &Pollable, deadline: &Pollable) -> Result<(), Error> {
  if poll(&[deadline, resource]).contains(&0) {
    Err(Error::Deadline)
  } else {
    Ok(())
  }
}

fn upload_can_continue(writable: &Pollable, response: &Pollable, deadline: &Pollable) -> Result<bool, Error> {
  let ready = poll(&[deadline, response, writable]);
  if ready.contains(&0) {
    return Err(Error::Deadline);
  }
  Ok(!ready.contains(&1))
}

fn write_body(body: OutgoingBody, mut data: &[u8], response: &Pollable, deadline: &Pollable) -> Result<(), Error> {
  if !data.is_empty() {
    let stream = body.write().map_err(|_| Error::Transport("outgoing body already used".into()))?;
    let writable = stream.subscribe();
    while !data.is_empty() {
      if !upload_can_continue(&writable, response, deadline)? {
        return Ok(());
      }
      let count = stream.check_write()?.min(CHUNK.min(data.len()) as u64) as usize;
      if count > 0 {
        stream.write(&data[..count])?;
        data = &data[count..];
      }
    }
    stream.flush()?;
    loop {
      if !upload_can_continue(&writable, response, deadline)? {
        return Ok(());
      }
      if stream.check_write()? > 0 {
        break;
      }
    }
  }
  OutgoingBody::finish(body, None)?;
  Ok(())
}

fn read_body(body: IncomingBody, limit: usize, deadline: &Pollable) -> Result<Vec<u8>, Error> {
  let mut data = Vec::new();
  {
    let stream = body.stream().map_err(|_| Error::Transport("incoming body already used".into()))?;
    let readable = stream.subscribe();
    loop {
      wait_for(&readable, deadline)?;
      let remaining = limit - data.len();
      match stream.read(CHUNK.min(remaining + 1) as u64) {
        Ok(bytes) if bytes.len() > remaining => return Err(Error::ResponseTooLarge),
        Ok(bytes) => data.extend_from_slice(&bytes),
        Err(StreamError::Closed) => break,
        Err(error) => return Err(error.into()),
      }
    }
  }
  let trailers = IncomingBody::finish(body);
  wait_for(&trailers.subscribe(), deadline)?;
  drop(ready_result(trailers.get(), "trailers")?);
  Ok(data)
}

// Both WASI futures return a single consumable result after readiness.
fn ready_result<T>(result: Option<Result<Result<T, ErrorCode>, ()>>, label: &str) -> Result<T, Error> {
  result
    .ok_or_else(|| Error::Transport(format!("{label} not ready")))?
    .map_err(|_| Error::Transport(format!("{label} already consumed")))?
    .map_err(Into::into)
}

pub fn send(request: OutgoingRequest, payload: &[u8], timeout_ms: u32, max_response_bytes: u32) -> Result<Response, Error> {
  if payload.len() > MAX_BODY {
    return Err(Error::RequestTooLarge);
  }
  if max_response_bytes as usize > MAX_BODY || timeout_ms == 0 {
    return Err(Error::InvalidLimit);
  }
  let duration = u64::from(timeout_ms) * 1_000_000;
  let deadline = subscribe_duration(duration);
  let options = RequestOptions::new();
  let unsupported = |()| Error::Transport("host rejected timeout option".into());
  options.set_connect_timeout(Some(duration)).map_err(unsupported)?;
  options.set_first_byte_timeout(Some(duration)).map_err(unsupported)?;
  options.set_between_bytes_timeout(Some(duration)).map_err(unsupported)?;
  let body = request
    .body()
    .map_err(|_| Error::Transport("request body already consumed".into()))?;
  let future = outgoing_handler::handle(request, Some(options))?;
  let response_ready = future.subscribe();
  if let Err(error) = write_body(body, payload, &response_ready, &deadline) {
    // A final response may race with the peer closing its request stream.
    if !response_ready.ready() || deadline.ready() {
      return Err(error);
    }
  }
  wait_for(&response_ready, &deadline)?;
  let response = ready_result(future.get(), "response")?;
  let status = response.status();
  let headers = response.headers().entries();
  let body = response
    .consume()
    .map_err(|_| Error::Transport("response body already consumed".into()))?;
  Ok(Response {
    status,
    headers,
    body: read_body(body, max_response_bytes as usize, &deadline)?,
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn preserves_http_failure_categories() {
    assert!(matches!(Error::from(ErrorCode::HttpRequestDenied), Error::CapabilityDenied));
    assert!(matches!(Error::from(ErrorCode::DestinationIpProhibited), Error::CapabilityDenied));
    assert!(matches!(Error::from(ErrorCode::DnsTimeout), Error::Deadline));
    assert!(matches!(Error::from(ErrorCode::HttpResponseTimeout), Error::Deadline));
    assert!(matches!(
      Error::from(ErrorCode::HttpResponseBodySize(None)),
      Error::ResponseTooLarge
    ));
    assert!(matches!(
      Error::from(ErrorCode::HttpRequestBodySize(Some(10))),
      Error::RequestTooLarge
    ));
    assert!(matches!(Error::from(ErrorCode::ConnectionRefused), Error::Transport(_)));
    assert!(matches!(Error::from(HeaderError::Forbidden), Error::CapabilityDenied));
    assert!(matches!(Error::from(HeaderError::InvalidSyntax), Error::InvalidTarget));
    assert!(matches!(Error::from(HeaderError::Immutable), Error::Transport(_)));
  }

  #[test]
  fn validates_outbound_request_headers() {
    assert!(
      validate_request_headers(&[
        ("x-request-id".into(), b"req-123".to_vec()),
        ("Authorization".into(), b"Bearer tok".to_vec()),
        ("X-Multi".into(), b"a".to_vec()),
        ("X-Multi".into(), b"b".to_vec()),
        ("X-Tab".into(), b"a\tb".to_vec()),
      ])
      .is_ok()
    );
    assert!(matches!(
      validate_request_headers(&[("Host".into(), b"evil.example".to_vec())]),
      Err(Error::CapabilityDenied)
    ));
    assert!(matches!(
      validate_request_headers(&[("Transfer-Encoding".into(), b"chunked".to_vec())]),
      Err(Error::CapabilityDenied)
    ));
    assert!(matches!(
      validate_request_headers(&[("Connection".into(), b"keep-alive".to_vec())]),
      Err(Error::CapabilityDenied)
    ));
    assert!(matches!(
      validate_request_headers(&[("".into(), b"v".to_vec())]),
      Err(Error::InvalidTarget)
    ));
    assert!(matches!(
      validate_request_headers(&[("Bad Name".into(), b"v".to_vec())]),
      Err(Error::InvalidTarget)
    ));
    assert!(matches!(
      validate_request_headers(&[("X-Inject".into(), b"ok\r\nEvil: 1".to_vec())]),
      Err(Error::InvalidTarget)
    ));
    assert!(matches!(
      validate_request_headers(&[("X-Nul".into(), b"a\0b".to_vec())]),
      Err(Error::InvalidTarget)
    ));
    let too_many: Vec<(String, Vec<u8>)> = (0..=MAX_HEADER_COUNT).map(|i| (format!("x-h-{i}"), b"1".to_vec())).collect();
    assert!(matches!(validate_request_headers(&too_many), Err(Error::RequestTooLarge)));
    assert!(matches!(
      validate_request_headers(&[("x-huge".into(), vec![b'a'; MAX_HEADER_BYTES + 1])]),
      Err(Error::RequestTooLarge)
    ));
  }
}

#[cfg(target_arch = "wasm32")]
mod component {
  wit_bindgen::generate!({ world: "transport" });
  use exports::calcit::http::upstream::{Failure, Guest, Header, Method, Response};
  use wasip2::http::types::{Method as HttpMethod, Scheme};

  struct Transport;
  export!(Transport);

  impl Guest for Transport {
    fn send(verb: Method, path: String, body: Vec<u8>, timeout_ms: u32, max_response_bytes: u32) -> Result<Response, Failure> {
      Self::send_with_headers(verb, path, Vec::new(), body, timeout_ms, max_response_bytes)
    }

    fn send_with_headers(
      verb: Method,
      path: String,
      headers: Vec<Header>,
      body: Vec<u8>,
      timeout_ms: u32,
      max_response_bytes: u32,
    ) -> Result<Response, Failure> {
      let origin = wasip2::cli::environment::get_environment()
        .into_iter()
        .find(|(name, _)| name == "CALCIT_HTTP_UPSTREAM")
        .map(|(_, origin)| origin)
        .ok_or(Failure::CapabilityDenied)?;
      let (scheme, authority) = origin.split_once("://").ok_or(Failure::InvalidTarget)?;
      let scheme = match scheme {
        "https" => Scheme::Https,
        "http" => Scheme::Http,
        _ => return Err(Failure::InvalidTarget),
      };
      if authority.is_empty() || authority.contains(['/', '?', '#', '@', '\\']) {
        return Err(Failure::InvalidTarget);
      }
      let upstream = super::Upstream { scheme, authority };
      let method = match verb {
        Method::Get => HttpMethod::Get,
        Method::Post => HttpMethod::Post,
      };
      let header_pairs: Vec<(String, Vec<u8>)> = headers.into_iter().map(|h| (h.name, h.value)).collect();
      let request = upstream.request_with_headers(&method, &path, &header_pairs)?;
      let response = super::send(request, &body, timeout_ms, max_response_bytes)?;
      Ok(Response {
        status: response.status,
        headers: response.headers.into_iter().map(|(name, value)| Header { name, value }).collect(),
        body: response.body,
      })
    }
  }

  impl From<super::Error> for Failure {
    fn from(error: super::Error) -> Self {
      match error {
        super::Error::InvalidTarget => Self::InvalidTarget,
        super::Error::InvalidLimit => Self::InvalidLimit,
        super::Error::Deadline => Self::Deadline,
        super::Error::CapabilityDenied => Self::CapabilityDenied,
        super::Error::RequestTooLarge => Self::RequestTooLarge,
        super::Error::ResponseTooLarge => Self::ResponseTooLarge,
        super::Error::Transport(detail) => Self::Transport(detail),
      }
    }
  }
}
