#![cfg(target_arch = "wasm32")]

wit_bindgen::generate!({ world: "client" });
use calcit::http::upstream::{Failure as Error, Method, Response, send};
use std::io::Write;
use wasip2::http::types::{Fields, IncomingRequest, OutgoingBody, OutgoingResponse, ResponseOutparam};

struct Loopback;
wasip2::http::proxy::export!(Loopback);

const LIMIT: usize = 4 * 1024 * 1024;

fn call(path: &str) -> Result<Response, Error> {
  if let Some(target) = path.strip_prefix("/calcit") {
    let post = target == "/post";
    let body: &[u8] = if post { &[0, 255, 128, 65] } else { &[] };
    let timeout = if target == "/slow" { 100 } else { 5000 };
    return routing::forward(post, target, body, timeout, 16)
      .map(|body| Response {
        status: 200,
        headers: vec![],
        body,
      })
      .map_err(Error::Transport);
  }
  let payload = match path {
    "/full" | "/over" => (0..LIMIT + usize::from(path == "/over")).map(|n| (n % 251) as u8).collect(),
    "/post" => vec![0, 255, 128, 65],
    _ => Vec::new(),
  };
  let target = match path {
    "/absolute-url" => "http://another.invalid/probe",
    "/network-path" => "//another.invalid/probe",
    other => other,
  };
  let method = if payload.is_empty() { Method::Get } else { Method::Post };
  let timeout = match path {
    "/zero-time" => 0,
    "/slow" | "/drip" => 300,
    _ => 5000,
  };
  let limit = match path {
    "/empty" | "/zero-limit" => 0,
    "/full" | "/over" => LIMIT,
    "/bad-limit" => LIMIT + 1,
    _ => 16,
  };
  send(method, target, &payload, timeout, limit as u32)
}

impl wasip2::exports::http::incoming_handler::Guest for Loopback {
  fn handle(request: IncomingRequest, out: ResponseOutparam) {
    let upstream = call(&request.path_with_query().unwrap_or_default()).unwrap_or_else(|error| {
      let kind = match error {
        Error::Deadline => "deadline",
        Error::CapabilityDenied => "denied",
        Error::RequestTooLarge => "request-too-large",
        Error::ResponseTooLarge => "response-too-large",
        Error::InvalidTarget => "invalid-target",
        Error::InvalidLimit => "invalid-limit",
        Error::Transport(ref detail) if detail == "deadline" => "deadline",
        Error::Transport(_) => "transport",
      };
      Response {
        status: 502,
        headers: Vec::new(),
        body: kind.as_bytes().to_vec(),
      }
    });
    let fields = Fields::new();
    for header in upstream.headers {
      if header.name.eq_ignore_ascii_case("x-route") {
        fields.append(&header.name, &header.value).unwrap();
      }
    }
    let response = OutgoingResponse::new(fields);
    response.set_status_code(upstream.status).unwrap();
    let body = response.body().unwrap();
    ResponseOutparam::set(out, Ok(response));
    {
      let mut writer = body.write().unwrap();
      writer.write_all(&upstream.body).unwrap();
      writer.flush().unwrap();
    }
    OutgoingBody::finish(body, None).unwrap();
  }
}
