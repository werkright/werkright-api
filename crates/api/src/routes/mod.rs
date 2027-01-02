//! HTTP handlers. Public routes carry their OpenAPI docs, the website's client is generated from /openapi.json.

mod admin;
mod auth;
mod contact;
mod ingest;
pub mod internal;
mod jobs;
mod logos;
mod me;
mod occupations;
mod salaries;
mod specs;

use crate::AppState;
use crate::services::users::applications::{ApplicationStatus, Direction, EventKind, Origin};
use crate::services::jobs::JobKind;
use crate::services::email::{Email, RenderedMail};
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{delete, get, post};
use std::convert::Infallible;
use tower_http::decompression::RequestDecompressionLayer;
use tower_http::trace::TraceLayer;
use utoipa::OpenApi;
use utoipa::openapi::Response;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use werkright_core::job::{ContractKind, Ir35, PayPeriod, Seniority, WorkingTime, Workplace};

#[derive(OpenApi)]
#[openapi(info(title = "werkright API", license(name = "AGPL-3.0-only")), components(schemas(ApplicationStatus, Direction, EventKind, Origin, JobKind, Workplace, PayPeriod, ContractKind, WorkingTime, Seniority, Ir35, Email, RenderedMail)))]
struct ApiDoc;

/// Snapshot size cap after gzip is undone, the biggest board today is about 15 MB.
const INGEST_LIMIT: usize = 256 * 1024 * 1024;

pub fn router(state: AppState) -> Router {
    let (public, mut spec) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(jobs::list_jobs))
        .routes(routes!(jobs::job_facets))
        .routes(routes!(jobs::job_sitemap))
        .routes(routes!(jobs::get_job))
        .routes(routes!(jobs::job_translation))
        .routes(routes!(salaries::get_salaries))
        .routes(routes!(occupations::list_occupations))
        .routes(routes!(occupations::get_occupation))
        .routes(routes!(occupations::list_occupation_cities))
        .routes(routes!(occupations::get_occupation_city))
        .routes(routes!(contact::post_contact))
        .routes(routes!(me::add_reads))
        .routes(routes!(contact::post_declaration))
        .routes(routes!(admin::admin_stats))
        .routes(routes!(admin::admin_users))
        .routes(routes!(admin::list_codes, admin::add_code))
        .routes(routes!(admin::delete_code))
        .routes(routes!(me::get_me, me::delete_me))
        .routes(routes!(me::search_jobs))
        .routes(routes!(me::read_job))
        .routes(routes!(me::list_saved))
        .routes(routes!(me::save_job, me::unsave_job))
        .routes(routes!(me::list_applications, me::post_application))
        .routes(routes!(me::sync_applications))
        .routes(routes!(me::get_application, me::patch_application, me::delete_application))
        .routes(routes!(me::post_events))
        .routes(routes!(me::delete_event))
        .routes(routes!(me::list_agents))
        .routes(routes!(me::delete_agent))
        .routes(routes!(me::grant_agent))
        .routes(routes!(me::import_collections))
        .routes(routes!(me::list_searches, me::put_search, me::delete_search))
        .routes(routes!(me::get_plan))
        .routes(routes!(me::refresh_plan))
        .routes(routes!(me::subscribe))
        .routes(routes!(me::redeem_code))
        .routes(routes!(me::cancel_plan))
        .routes(routes!(me::resume_plan))
        .split_for_parts();
    // Every /v1/me route answers 401 without a session.
    for (_, item) in spec.paths.paths.iter_mut().filter(|(path, _)| path.starts_with("/v1/me")) {
        for op in [&mut item.get, &mut item.put, &mut item.post, &mut item.patch, &mut item.delete].into_iter().flatten() {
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
        .route("/agent/token", post(me::agent_token))
        .route("/logos/{file}", get(logos::logo))
        .route("/stripe/events", post(me::stripe_event))
        .route("/v1/me/applies/reserve", post(me::reserve_apply))
        .route("/v1/me/applies/{id}", delete(me::release_apply))
        .route("/v1/me/flows", get(specs::user_flows))
        .route("/v1/me/flow-reports", post(specs::report_flow))
        .route("/v1/me/suggestions", post(specs::suggest))
        .route("/v1/me/news", get(me::search_news))
        .route("/internal/sources/{source}/scopes", get(ingest::scopes))
        .route("/internal/sources/{source}/release", post(ingest::release))
        .route("/internal/runs", post(ingest::report_run))
        .route("/internal/health", get(ingest::health))
        .route("/internal/specs", get(specs::active_specs).post(specs::push_spec).layer(DefaultBodyLimit::max(INGEST_LIMIT)))
        .route("/internal/specs/{site}/pin", post(specs::pin_spec))
        .route("/internal/specs/{site}/jobs", get(specs::form_jobs))
        .route("/internal/specs/{site}/{revision}", get(specs::get_spec))
        .route("/internal/ingest", post(ingest::ingest).layer::<_, Infallible>((RequestDecompressionLayer::new(), DefaultBodyLimit::max(INGEST_LIMIT))))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
