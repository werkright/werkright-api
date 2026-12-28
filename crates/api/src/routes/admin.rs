use crate::AppState;
use crate::error::{ApiError, ApiResult};
use crate::routes::auth::SessionUser;
use crate::services::admin::{self, AdminStats, AdminUser};
use crate::services::users::plan::{self, CodeInput, PlanCode};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;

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

/// The invitations to the paid plan, for the operator only.
#[utoipa::path(get, path = "/v1/admin/codes", responses((status = 200, body = Vec<PlanCode>), (status = 401), (status = 404)))]
pub async fn list_codes(State(state): State<AppState>, SessionUser(user): SessionUser) -> ApiResult<Json<Vec<PlanCode>>> {
    if !user.admin {
        return Err(ApiError::NotFound);
    }
    Ok(Json(plan::codes(&state.db).await?))
}

/// A new invitation, answers with all of them.
#[utoipa::path(post, path = "/v1/admin/codes", request_body = CodeInput, responses((status = 200, body = Vec<PlanCode>), (status = 400), (status = 401), (status = 404)))]
pub async fn add_code(State(state): State<AppState>, SessionUser(user): SessionUser, Json(input): Json<CodeInput>) -> ApiResult<Json<Vec<PlanCode>>> {
    if !user.admin {
        return Err(ApiError::NotFound);
    }
    Ok(Json(plan::add_code(&state.db, input).await?))
}

/// Closes an invitation for new accounts.
#[utoipa::path(delete, path = "/v1/admin/codes/{code}", params(("code" = String, Path)), responses((status = 204), (status = 401), (status = 404)))]
pub async fn delete_code(State(state): State<AppState>, SessionUser(user): SessionUser, Path(code): Path<String>) -> ApiResult<StatusCode> {
    if !user.admin {
        return Err(ApiError::NotFound);
    }
    plan::delete_code(&state.db, &code).await?;
    Ok(StatusCode::NO_CONTENT)
}
