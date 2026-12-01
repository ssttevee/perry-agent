//! The client WebSocket. Native: `tokio-tungstenite`. Wasm: the browser WebSocket (`gloo-net`).
//!
//! Both targets give the same two halves: [`WsTx`] sends [`ClientMsg`] and [`WsRx`] reads
//! [`ServerMsg`].

use crate::error::{Error, Result};
use futures::{SinkExt, StreamExt};
use perry_protocol::client_ws::{ClientMsg, ServerMsg};

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use super::*;
    use tokio_tungstenite::tungstenite::{self, Message, client::IntoClientRequest};
    use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

    type Stream = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

    pub struct WsTx(futures::stream::SplitSink<Stream, Message>);
    pub struct WsRx(futures::stream::SplitStream<Stream>);

    pub async fn connect(url: &str, token: Option<&str>) -> Result<(WsTx, WsRx)> {
        let mut request = url
            .into_client_request()
            .map_err(|e| Error::WebSocket(e.to_string()))?;
        if let Some(token) = token {
            let value = format!("Bearer {token}")
                .parse()
                .map_err(|_| Error::WebSocket("token has bad characters".to_owned()))?;
            request.headers_mut().insert("Authorization", value);
        }
        let (stream, _) = tokio_tungstenite::connect_async(request)
            .await
            .map_err(|e| match e {
                tungstenite::Error::Http(r) if r.status().as_u16() == 401 => Error::Unauthorized,
                e => Error::WebSocket(e.to_string()),
            })?;
        let (tx, rx) = stream.split();
        Ok((WsTx(tx), WsRx(rx)))
    }

    impl WsTx {
        pub async fn send(&mut self, msg: &ClientMsg) -> Result<()> {
            let text = serde_json::to_string(msg).map_err(|e| Error::Decode(e.to_string()))?;
            self.0
                .send(Message::text(text))
                .await
                .map_err(|e| Error::WebSocket(e.to_string()))
        }
    }

    impl WsRx {
        /// The next message. `None` means the connection closed. A frame that does not decode
        /// gives `Some(Err(Decode))`. The connection stays usable.
        pub async fn next(&mut self) -> Option<Result<ServerMsg>> {
            loop {
                return match self.0.next().await? {
                    Ok(Message::Text(text)) => Some(
                        serde_json::from_str(text.as_str())
                            .map_err(|e| Error::Decode(e.to_string())),
                    ),
                    Ok(Message::Close(_)) => None,
                    Ok(_) => continue,
                    Err(e) => Some(Err(Error::WebSocket(e.to_string()))),
                };
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use super::*;
    use gloo_net::websocket::{Message, futures::WebSocket};

    pub struct WsTx(futures::stream::SplitSink<WebSocket, Message>);
    pub struct WsRx(futures::stream::SplitStream<WebSocket>);

    /// The browser cannot set headers. With a token, it sends the bearer subprotocol (design-v7
    /// section 7). Without a token, it sends the cookie of the own origin.
    pub async fn connect(url: &str, token: Option<&str>) -> Result<(WsTx, WsRx)> {
        let socket = match token {
            Some(token) => {
                let bearer = format!("perry.bearer.{token}");
                WebSocket::open_with_protocols(url, &["perry.v1", bearer.as_str()])
            }
            None => WebSocket::open(url),
        }
        .map_err(|e| Error::WebSocket(e.to_string()))?;
        let (tx, rx) = socket.split();
        Ok((WsTx(tx), WsRx(rx)))
    }

    impl WsTx {
        pub async fn send(&mut self, msg: &ClientMsg) -> Result<()> {
            let text = serde_json::to_string(msg).map_err(|e| Error::Decode(e.to_string()))?;
            self.0
                .send(Message::Text(text))
                .await
                .map_err(|e| Error::WebSocket(e.to_string()))
        }
    }

    impl WsRx {
        pub async fn next(&mut self) -> Option<Result<ServerMsg>> {
            loop {
                return match self.0.next().await? {
                    Ok(Message::Text(text)) => {
                        Some(serde_json::from_str(&text).map_err(|e| Error::Decode(e.to_string())))
                    }
                    Ok(Message::Bytes(_)) => continue,
                    Err(gloo_net::websocket::WebSocketError::ConnectionClose(_)) => None,
                    Err(e) => Some(Err(Error::WebSocket(e.to_string()))),
                };
            }
        }
    }
}

pub(crate) use imp::{WsRx, WsTx, connect};
