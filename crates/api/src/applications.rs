use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Stage of one application in the tracker. The website keeps the tracker in the browser until
/// accounts exist. The spec still carries the enum, so the generated client never keeps a copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApplicationStatus {
    Applied,
    Interviewing,
    Offer,
    Rejected,
    Archived,
}
