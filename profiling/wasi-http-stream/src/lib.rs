use wasip3::http::types::{ErrorCode, Fields, Request, Response};
use wasip3::wit_future;

#[link(wasm_import_module = "routing")]
unsafe extern "C" {
  #[link_name = "epoch-millis"]
  fn epoch_millis(seconds: i64, nanos: u32) -> f64;
  #[link_name = "invert-byte"]
  fn invert_byte(b: f64) -> f64;
  #[link_name = "route-status"]
  fn route_status(ptr: *const u8, len: usize) -> f64;
}

struct Echo;
wasip3::http::service::export!(Echo);

impl wasip3::exports::http::handler::Guest for Echo {
  async fn handle(request: Request) -> Result<Response, ErrorCode> {
    let path = request.get_path_with_query().unwrap_or_default();
    let path = path.split_once('?').map_or(path.as_str(), |(path, _)| path);
    let status = unsafe { route_status(path.as_ptr(), path.len()) } as u16;
    let (sent, done) = wit_future::new(|| Ok(()));
    drop(sent);
    let (mut body, trailers) = Request::consume_body(request, done);
    let (mut output, transformed) = wasip3::wit_stream::new();
    wasip3::wit_bindgen::spawn_local(async move {
      loop {
        let (status, mut chunk) = body.read(Vec::with_capacity(16384)).await;
        if !chunk.is_empty() {
          for byte in &mut chunk {
            *byte = unsafe { invert_byte(*byte as f64) } as u8;
          }
          if !output.write_all(chunk).await.is_empty() {
            break;
          }
        }
        if matches!(status, wasip3::wit_bindgen::StreamResult::Dropped) {
          break;
        }
      }
    });
    let instant = wasip3::clocks::system_clock::now();
    let timestamp = unsafe { epoch_millis(instant.seconds, instant.nanoseconds) };
    let headers = Fields::new();
    headers
      .append("x-calcit-time-ms", timestamp.to_string().as_bytes())
      .map_err(|_| ErrorCode::InternalError(Some("failed to set timestamp header".into())))?;
    let (response, _) = Response::new(headers, Some(transformed), trailers);
    response.set_status_code(status).unwrap();
    Ok(response)
  }
}
