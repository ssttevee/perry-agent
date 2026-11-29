//! User lookup for the "Add member" form.

use axum::Json;
use axum::extract::State;
use perry_protocol::rest::*;
use perry_protocol::{self as p};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Query};
use super::mapping;
use super::state::AppState;
use crate::db::Action;

/// The most users that one lookup returns.
const LOOKUP_LIMIT: u32 = 20;

/// `GET /users?query=`: find users by name or email.
///
/// Instance admins and owners of a workspace can use it. Other users get 403. The answer has
/// the public user fields only. An empty query gives an empty list: this is a lookup, not a
/// directory.
pub async fn search(
    State(st): State<AppState>,
    Auth(user): Auth,
    Query(q): Query<SearchUsersQuery>,
) -> ApiResult<Json<List<p::User>>> {
    let allowed = st
        .db
        .can(&user.user_id, Action::EditGlobalConfig, None)
        .await?
        || st.db.owns_a_workspace(&user.user_id).await?;
    if !allowed {
        return Err(ApiErr::forbidden(
            "only instance admins and workspace owners can look up users",
        ));
    }
    let rows = st.db.search_users(&q.query, LOOKUP_LIMIT).await?;
    let items = rows.iter().map(mapping::user).collect::<Result<_, _>>()?;
    Ok(Json(List { items }))
}
