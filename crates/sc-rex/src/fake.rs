//! A server for tests, on one end of a socket pair.

use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde_json::{json, Value};
use tungstenite::handshake::server::{Request, Response};
use tungstenite::http::HeaderValue;
use tungstenite::{Message, WebSocket};

use crate::{proto, Control};

/// Between two events of an answer's `then`.
const APART: Duration = Duration::from_millis(20);

fn accept(stream: UnixStream, subprotocol: &'static str) -> WebSocket<UnixStream> {
    tungstenite::accept_hdr(stream, |_: &Request, mut response: Response| {
        response.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            HeaderValue::from_static(subprotocol),
        );
        Ok(response)
    })
    .unwrap()
}

/// The server's end of a data stream that any HELLO opens, and the HELLO.
pub fn data(stream: UnixStream, subprotocol: &'static str) -> (WebSocket<UnixStream>, Vec<u8>) {
    let mut ws = accept(stream, subprotocol);
    let hello = ws.read().unwrap().into_data().to_vec();
    let mut welcome = vec![0x81; 32];
    welcome[17..20].fill(0);
    ws.send(Message::binary(welcome)).unwrap();
    (ws, hello)
}

/// Welcomes, then sends an event and `answer`'s payload or error for every
/// request, and after it the events it has under `then`, the first of them
/// `ahead` counted as sent before it. With no answer it hangs up.
pub fn serve(stream: UnixStream, mut answer: impl FnMut(&Value) -> Option<Value>) {
    let mut ws = accept(stream, proto::CONTROL);
    let mut seq = 0;
    while let Ok(msg) = ws.read() {
        let Message::Text(text) = msg else { continue };
        let msg: Value = serde_json::from_str(&text).unwrap();
        let mut then = Value::Null;
        let replies = if msg["type"] == "hello" {
            vec![json!({
                "type": "welcome",
                "protocol": proto::CONTROL,
                "client": {"id": "client:me"},
                "limits": {"max_message_bytes": 65536},
            })]
        } else {
            seq += 1;
            let Some(mut response) = answer(&msg) else {
                return;
            };
            then = response["then"].take();
            response["type"] = "response".into();
            response["id"] = msg["id"].clone();
            let ahead = response["ahead"].take().as_u64().unwrap_or(0);
            response["seq"] = (seq + ahead).into();
            vec![
                json!({"type": "event", "seq": seq, "payload": {"type": "noise"}}),
                response,
            ]
        };
        for reply in replies {
            ws.send(Message::text(reply.to_string())).unwrap();
        }
        for event in then.as_array().into_iter().flatten() {
            std::thread::sleep(APART);
            seq += 1;
            let event = json!({"type": "event", "seq": seq, "payload": event});
            ws.send(Message::text(event.to_string())).unwrap();
        }
    }
}

pub fn connect_to(
    mut answer: impl FnMut(&Value) -> Value + Send + 'static,
) -> (Control<UnixStream>, UnixStream) {
    let (ours, theirs) = UnixStream::pair().unwrap();
    std::thread::spawn(move || serve(theirs, |msg| Some(answer(msg))));
    let control = Control::open(ours.try_clone().unwrap(), "test", None).unwrap();
    (control, ours)
}
