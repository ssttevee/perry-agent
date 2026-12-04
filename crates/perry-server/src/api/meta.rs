//! `GET /version`.

use axum::{Extension, Json};
use perry_protocol::rest::VersionResponse;

/// Set by the app router: true when this server serves a web client at its own origin.
#[derive(Debug, Clone, Copy)]
pub struct WebClientFlag(pub bool);

pub async fn version(flag: Option<Extension<WebClientFlag>>) -> Json<VersionResponse> {
    let mut response = VersionResponse::new(env!("CARGO_PKG_VERSION"));
    response.build = Some(crate::BUILD_ID.to_owned());
    // The server has private sessions (WI-156). A client shows the switch only then.
    response.private_sessions = true;
    response.web_client = flag.is_some_and(|Extension(f)| f.0);
    Json(response)
}
