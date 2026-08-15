use crate::auth::AuthUser;
use crate::error::AppResult;
use crate::models::PartOffer;
use crate::router::AppState;
use crate::store::{offers, parts};
use axum::extract::{Path, State};
use axum::Extension;
use axum::Json;
use uuid::Uuid;

pub async fn list_part_offers(
    State(state): State<AppState>,
    Extension(_auth): Extension<AuthUser>,
    Path(id): Path<Uuid>,
) -> AppResult<Json<Vec<PartOffer>>> {
    let _ = parts::get_by_id(&state.pool, id).await?;
    let rows = offers::list_for_part(&state.pool, id).await?;
    Ok(Json(rows))
}
