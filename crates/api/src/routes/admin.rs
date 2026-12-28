use crate::AppState;
use crate::error::{ApiError, ApiResult};
use crate::routes::auth::SessionUser;
use crate::services::admin::{self, AdminStats, AdminUser};
use axum::Json;
use axum::extract::State;

/// The operator's numbers. For anybody else the route does not exist, an agent's token does not open it either.
#[utoipa::path(get, path = "/v1/admin/stats", responses((status = 200, body = AdminStats), (status = 401), (status = 404)))]
pub async fn admin_stats(State(state): State<AppState>, SessionUser(user): SessionUser) -> ApiResult<Json<AdminStats>> {
    if !user.admin {
        return Err(ApiError::NotFound);
    }
    Ok(Json(admin::stats(&state.db).await?))
}

/// The newest accounts, for the operator only.
#[utoipa::path(get, path = "/v1/admin/users", responses((status = 200, body = Vec<AdminUser>), (status = 401), (status = 404)))]
pub async fn admin_users(State(state): State<AppState>, SessionUser(user): SessionUser) -> ApiResult<Json<Vec<AdminUser>>> {
    if !user.admin {
        return Err(ApiError::NotFound);
    }
    Ok(Json(admin::users(&state.db).await?))
}
