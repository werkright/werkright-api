//! HTTP handlers. Public routes carry their OpenAPI docs, the website's client is generated from /openapi.json.

mod auth;
mod ingest;
pub mod internal;
mod jobs;
mod me;
mod salaries;
mod specs;

use crate::AppState;
use crate::services::users::collections::ApplicationStatus;
use crate::services::jobs::JobKind;
use crate::services::users::search_mail::{RenderedMail, SavedSearchMail};
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post};
use std::convert::Infallible;
use tower_http::decompression::RequestDecompressionLayer;
use tower_http::trace::TraceLayer;
use utoipa::OpenApi;
use utoipa::openapi::Response;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use werkright_core::job::{ContractKind, PayPeriod, Seniority, WorkingTime, Workplace};

#[derive(OpenApi)]
#[openapi(info(title = "werkright API", license(name = "AGPL-3.0-only")), components(schemas(ApplicationStatus, JobKind, Workplace, PayPeriod, ContractKind, WorkingTime, Seniority, SavedSearchMail, RenderedMail)))]
struct ApiDoc;

/// Snapshot size cap after gzip is undone, the biggest board today is about 15 MB.
const INGEST_LIMIT: usize = 256 * 1024 * 1024;

pub fn router(state: AppState) -> Router {
    let (public, mut spec) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(jobs::list_jobs))
        .routes(routes!(jobs::job_facets))
        .routes(routes!(jobs::get_job))
        .routes(routes!(salaries::get_salaries))
        .routes(routes!(me::get_me))
        .routes(routes!(me::list_saved))
        .routes(routes!(me::save_job, me::unsave_job))
        .routes(routes!(me::list_applications))
        .routes(routes!(me::put_application, me::delete_application))
        .routes(routes!(me::import_collections))
        .routes(routes!(me::list_searches, me::put_search, me::delete_search))
        .split_for_parts();
    // Every /v1/me route answers 401 without a session.
    for (_, item) in spec.paths.paths.iter_mut().filter(|(path, _)| path.starts_with("/v1/me")) {
        for op in [&mut item.get, &mut item.put, &mut item.post, &mut item.delete].into_iter().flatten() {
            op.responses.responses.insert("401".into(), Response::new("").into());
        }
    }
    Router::new()
        .merge(public)
        .route("/openapi.json", get(|| async move { axum::Json(spec) }))
        .route("/health", get(|| async { "ok" }))
        .route("/auth/{provider}/login", get(auth::login))
        .route("/auth/{provider}/callback", get(auth::callback))
        .route("/auth/logout", post(auth::logout))
        .route("/internal/sources/{source}/scopes", get(ingest::scopes))
        .route("/internal/sources/{source}/release", post(ingest::release))
        .route("/internal/runs", post(ingest::report_run))
        .route("/internal/health", get(ingest::health))
        .route("/internal/specs", get(specs::active_specs).post(specs::push_spec).layer(DefaultBodyLimit::max(INGEST_LIMIT)))
        .route("/internal/specs/{site}/pin", post(specs::pin_spec))
        .route("/internal/specs/{site}/{revision}", get(specs::get_spec))
        .route("/internal/ingest", post(ingest::ingest).layer::<_, Infallible>((RequestDecompressionLayer::new(), DefaultBodyLimit::max(INGEST_LIMIT))))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
