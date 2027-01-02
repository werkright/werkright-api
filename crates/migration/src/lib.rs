pub use sea_orm_migration::prelude::*;

mod m20261220_000001_baseline;
mod m20261220_000002_job_nuts;
mod m20261221_000003_job_language;
mod m20261221_000004_applications;
mod m20261221_000005_job_translation;
mod m20261222_000006_scope_low;
mod m20261222_000007_flow_report;
mod m20261223_000008_scope_hidden;
mod m20261224_000009_plan;
mod m20261226_000010_employer_logo;
mod m20261227_000011_flow_report_trace;
mod m20261227_000013_flow_missing;
mod m20261228_000012_admin;
mod m20261228_000014_occupation_pay;
mod m20261228_000015_plan_code;
mod m20261228_000016_suggestion;
mod m20261229_000017_agent_version;
mod m20261229_000018_early_offer;
mod m20270101_000019_google_notice;
mod m20270102_000020_occupation_city;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(m20261220_000001_baseline::Migration), Box::new(m20261220_000002_job_nuts::Migration), Box::new(m20261221_000003_job_language::Migration), Box::new(m20261221_000004_applications::Migration), Box::new(m20261221_000005_job_translation::Migration), Box::new(m20261222_000006_scope_low::Migration), Box::new(m20261222_000007_flow_report::Migration), Box::new(m20261223_000008_scope_hidden::Migration), Box::new(m20261224_000009_plan::Migration), Box::new(m20261226_000010_employer_logo::Migration), Box::new(m20261227_000011_flow_report_trace::Migration), Box::new(m20261227_000013_flow_missing::Migration), Box::new(m20261228_000012_admin::Migration), Box::new(m20261228_000014_occupation_pay::Migration), Box::new(m20261228_000015_plan_code::Migration), Box::new(m20261228_000016_suggestion::Migration), Box::new(m20261229_000017_agent_version::Migration), Box::new(m20261229_000018_early_offer::Migration), Box::new(m20270101_000019_google_notice::Migration), Box::new(m20270102_000020_occupation_city::Migration)]
    }
}
