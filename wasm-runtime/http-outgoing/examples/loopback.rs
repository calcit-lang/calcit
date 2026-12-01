#![cfg(target_arch = "wasm32")]

use calcit_wasm_http_outgoing::{Error, send};
use std::io::Write;
use wasip2::http::types::{Fields, IncomingRequest, Method, OutgoingBody, OutgoingRequest, OutgoingResponse, ResponseOutparam, Scheme};

struct Loopback;
wasip2::http::proxy::export!(Loopback);

const LIMIT: usize = 4 * 1024 * 1024;

fn call(path: &str) -> Result<(u16, Vec<u8>), Error> {
  let request = OutgoingRequest::new(Fields::new());
  // The test driver supplies only the ephemeral port of its own loopback server.
  request
    .set_authority(Some(concat!("127.0.0.1:", env!("CALCIT_TEST_UPSTREAM_PORT"))))
    .unwrap();
  request.set_scheme(Some(&Scheme::Http)).unwrap();
  request.set_path_with_query(Some(path)).unwrap();
  let payload = match path {
    "/full" | "/over" => (0..LIMIT + usize::from(path == "/over")).map(|n| (n % 251) as u8).collect(),
    "/post" => vec![0, 255, 128, 65],
    _ => Vec::new(),
  };
  request
    .set_method(if payload.is_empty() { &Method::Get } else { &Method::Post })
    .unwrap();
  let timeout = match path {
    "/zero-time" => 0,
    "/slow" | "/drip" => 300,
    _ => 5000,
  };
  let limit = match path {
    "/empty" => 0,
    "/full" | "/over" => LIMIT,
    "/bad-limit" => LIMIT + 1,
    _ => 16,
  };
  let response = send(request, &payload, timeout, limit as u32)?;
  Ok((response.status, response.body))
}

impl wasip2::exports::http::incoming_handler::Guest for Loopback {
  fn handle(request: IncomingRequest, out: ResponseOutparam) {
    let (status, bytes) = call(&request.path_with_query().unwrap_or_default()).unwrap_or_else(|error| {
      let kind = match error {
        Error::Deadline => "deadline",
        Error::CapabilityDenied => "denied",
        Error::RequestTooLarge => "request-too-large",
        Error::ResponseTooLarge => "response-too-large",
        Error::InvalidLimit => "invalid-limit",
        Error::Transport(_) => "transport",
      };
      (502, kind.as_bytes().to_vec())
    });
    let response = OutgoingResponse::new(Fields::new());
    response.set_status_code(status).unwrap();
    let body = response.body().unwrap();
    ResponseOutparam::set(out, Ok(response));
    {
      let mut writer = body.write().unwrap();
      writer.write_all(&bytes).unwrap();
      writer.flush().unwrap();
    }
    OutgoingBody::finish(body, None).unwrap();
  }
}
