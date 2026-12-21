//! The job field the list filters by, one of 16 (owner decision 2026-12-19, definitions and boundary examples in
//! `backup/research/job-fields.md`). The release's field head decides, a job it abstains on takes the field of the
//! ISCO unit group the estimate pass stored (`data/isco_fields.tsv`).

use std::sync::LazyLock;

/// Ids in the order the site lists them. The first five are the IT group (`IT_GROUP`).
pub const FIELDS: [&str; 16] = [
    "software",
    "it_ops",
    "data_ai",
    "it_consulting",
    "product_ux",
    "design_media",
    "marketing",
    "sales_service",
    "finance_legal",
    "hr_admin",
    "management",
    "engineering",
    "production_logistics",
    "health_social",
    "education_research",
    "retail_hospitality",
];

pub const IT_GROUP: [&str; 5] = ["software", "it_ops", "data_ai", "it_consulting", "product_ux"];

static ISCO_FIELDS: LazyLock<Vec<(&'static str, &'static str)>> = LazyLock::new(|| {
    include_str!("../../../data/isco_fields.tsv")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once('\t'))
        .filter_map(|(prefix, field)| FIELDS.iter().find(|f| **f == field).map(|f| (prefix, *f)))
        .collect()
});

/// The field of an ISCO-08 unit group, from its most specific prefix.
pub fn of_isco(isco: &str) -> Option<&'static str> {
    ISCO_FIELDS.iter().filter(|(prefix, _)| isco.starts_with(prefix)).max_by_key(|(prefix, _)| prefix.len()).map(|(_, field)| *field)
}
