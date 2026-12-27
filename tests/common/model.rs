//! Read a Responses request, not a transport control frame. While a tool or
//! another client is busy the host can probe a reused connection with a
//! binary nonce. Tungstenite queues the matching pong when it reads a ping.
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};

pub(crate) async fn request(ws: &mut WebSocketStream<TcpStream>) -> Value {
    loop {
        let frame = ws
            .next()
            .await
            .expect("WebSocket closed before model request")
            .expect("failed to read model request");
        match frame {
            Message::Ping(_) => ws.flush().await.expect("failed to reply to idle probe"),
            Message::Pong(_) => (),
            Message::Text(text) => {
                return serde_json::from_str(&text).expect("model request should be JSON");
            }
            other => panic!("expected a text model request, got {other:?}"),
        }
    }
}
