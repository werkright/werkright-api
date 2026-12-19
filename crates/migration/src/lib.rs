pub use sea_orm_migration::prelude::*;

mod m20261215_000001_ingest;
mod m20261216_000001_auth;
mod m20261216_000002_source_expiry;
mod m20261216_000003_job_facets;
mod m20261216_000004_site_specs;
mod m20261217_000001_scope_quarantine;
mod m20261217_000002_contract_pay;
mod m20261218_000003_contract_index;
mod m20261218_000004_rules_version;
mod m20261218_000005_level_time_index;
mod m20261218_000001_source_runs;
mod m20261218_000002_source_alerts;
mod m20261218_000006_pay_estimate;
mod m20261218_000007_filter_columns;
mod m20261218_000008_column_filter_indexes;
mod m20261218_000009_model_quality;
mod m20261218_000010_dedup;
mod m20261218_000011_occupation;
mod m20261218_000012_text_fingerprint;
mod m20261218_000013_title_key;
mod m20261219_000014_it;
mod m20261219_000015_region;
mod m20261219_000016_pay_index;
mod m20261219_000017_workplace;
mod m20261219_000018_saved_search;
mod m20261219_000019_job_field;
mod m20261219_000020_field_index;
mod m20261220_000021_search_mail;
mod m20261220_000022_search_trigrams;
mod m20261220_000023_pay_facet;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(m20261215_000001_ingest::Migration), Box::new(m20261216_000001_auth::Migration), Box::new(m20261216_000002_source_expiry::Migration), Box::new(m20261216_000003_job_facets::Migration), Box::new(m20261216_000004_site_specs::Migration), Box::new(m20261217_000001_scope_quarantine::Migration), Box::new(m20261217_000002_contract_pay::Migration), Box::new(m20261218_000001_source_runs::Migration), Box::new(m20261218_000002_source_alerts::Migration), Box::new(m20261218_000003_contract_index::Migration), Box::new(m20261218_000004_rules_version::Migration), Box::new(m20261218_000005_level_time_index::Migration), Box::new(m20261218_000006_pay_estimate::Migration), Box::new(m20261218_000007_filter_columns::Migration), Box::new(m20261218_000008_column_filter_indexes::Migration), Box::new(m20261218_000009_model_quality::Migration), Box::new(m20261218_000010_dedup::Migration), Box::new(m20261218_000011_occupation::Migration), Box::new(m20261218_000012_text_fingerprint::Migration), Box::new(m20261218_000013_title_key::Migration), Box::new(m20261219_000014_it::Migration), Box::new(m20261219_000015_region::Migration), Box::new(m20261219_000016_pay_index::Migration), Box::new(m20261219_000017_workplace::Migration), Box::new(m20261219_000018_saved_search::Migration), Box::new(m20261219_000019_job_field::Migration), Box::new(m20261219_000020_field_index::Migration), Box::new(m20261220_000021_search_mail::Migration), Box::new(m20261220_000022_search_trigrams::Migration), Box::new(m20261220_000023_pay_facet::Migration)]
    }
}
