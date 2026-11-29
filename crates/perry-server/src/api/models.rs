//! The model list of a workspace (design-v3 section 3).
//!
//! `GET /workspaces/{ws}/models` needs the `View` right. The runner asks pi for the models in
//! a short process. The default model comes from the generated pi settings. A pi failure
//! gives 502 with the pi error text.

use axum::Json;
use axum::extract::State;
use perry_protocol::WorkspaceId;
use perry_protocol::rest::ModelsResponse;

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Path};
use super::state::AppState;
use crate::db::Action;

pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
) -> ApiResult<Json<ModelsResponse>> {
    let ws_id = ws.to_string();
    st.authorize(&user, &ws_id, Action::View).await?;
    let items = st.runner.models(ws, st.ws_root.clone()).await?;
    let default = crate::layers::default_model(&st.db, &ws_id)
        .await
        .map_err(ApiErr::internal)?;
    Ok(Json(ModelsResponse { items, default }))
}
