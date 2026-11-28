//! `GET /version`.

use axum::Json;
use perry_protocol::rest::VersionResponse;

pub async fn version() -> Json<VersionResponse> {
    Json(VersionResponse::new(env!("CARGO_PKG_VERSION")))
}
