//! The model list of the fixture (WI-045): `GET /workspaces/{ws}/models`.
//!
//! Two providers: `fast` has a model without reasoning (`f1`) and `deep` has two reasoning
//! models (`d1` and `d2`) with different levels. The default model is `deep/d1`. The fixture
//! records the model list calls and the `POST /sessions/{s}/model` bodies.

use super::{Shared, St, authorized};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Models {
    /// The number of list calls.
    pub requests: u32,
    /// The list call fails with `502` while this is set.
    pub fail: bool,
    /// The default model is missing from the list (the answer names `gone/none`).
    pub missing_default: bool,
    /// The bodies of `POST /sessions/{s}/model`, with the session ID as `session`.
    pub sets: Vec<Value>,
}

pub(crate) fn routes() -> Router<Arc<Shared>> {
    Router::new().route("/api/v1/workspaces/{ws}/models", get(list_models))
}

fn model(provider: &str, id: &str, name: &str, levels: &[&str]) -> Value {
    // `fast` models take text only; the others take text and images.
    let input = if provider == "fast" {
        json!(["text"])
    } else {
        json!(["text", "image"])
    };
    json!({"provider": provider, "id": id, "name": name, "reasoning": levels.len() > 1,
           "thinking_levels": levels, "input": input})
}

async fn list_models(State(sh): St, h: HeaderMap, Path(_ws): Path<String>) -> Response {
    if !authorized(&h) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let (fail, missing) = {
        let mut st = sh.state.lock().unwrap();
        st.models.requests += 1;
        (st.models.fail, st.models.missing_default)
    };
    if fail {
        return (
            StatusCode::BAD_GATEWAY,
            [("content-type", "application/json")],
            r#"{"code":"runner_error","message":"pi failed: no API key for provider fast"}"#,
        )
            .into_response();
    }
    let default = if missing {
        json!({"provider": "gone", "id": "none"})
    } else {
        json!({"provider": "deep", "id": "d1", "thinking": "low"})
    };
    axum::Json(json!({
        "items": [
            model("fast", "f1", "Fast One", &["off"]),
            model("deep", "d1", "Deep One", &["off", "low", "high"]),
            model("deep", "d2", "Deep Two", &["off", "low", "medium", "high", "xhigh"]),
        ],
        "default": default,
    }))
    .into_response()
}
