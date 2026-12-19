//! The job field the list filters by, one of 16 (owner decision 2026-12-19, definitions and boundary examples in
//! `backup/research/job-fields.md`). Until the release's field head exists this rule sets it: title words first for the
//! roles ISCO places badly (product, UX, data, SEO, SAP), then the ISCO unit group the estimate pass stored.

use regex::Regex;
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

/// Title words that decide the field before ISCO, first match wins. Order matters: "Data Engineer" is data before
/// software, "SAP Developer" is ERP consulting before software, "Personalentwickler" is HR before software.
static TITLE_RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"personalentwickl|recruit|talent acquisition|personalreferent|personalsachbearbeit|\bhr\b|human resources|payroll|lohnbuchhalt", "hr_admin"),
        (r"sales development|\b(sdr|bdr)\b|account executive", "sales_service"),
        (r"fachinformatik\w* (für )?systemintegration|systemintegration|\bit\b[ -]?(systems? )?(engineer|administrat|specialist|spezialist|techniker)", "it_ops"),
        (r"engineering manager|head of engineering|vp,? engineering|\bcto\b", "software"),
        (r"customer support|kundensupport|support (specialist|expert|agent|representative)", "sales_service"),
        (r"\bproduct (owner|manager|lead)\b.*\b(food|lebensmittel|bank|insurance|versicherung|fashion|mode|automotive)\b", "management"),
        (r"product (owner|manager|lead|management)|produktmanager|produktverantwort|scrum master|agile coach|\b(ux|ui)\b|user experience|user interface|interaction design|ux research|it.?projekt|it project|technical program manager", "product_ux"),
        (r"data (scien|analy|engineer|architect)|machine learning|\bml\b|\b(ai|ki)\b (engineer|entwickl|research|scien)|business intelligence|\bbi (developer|analyst|engineer)|analytics engineer|datenanaly", "data_ai"),
        (r"\bsap\b|salesforce|dynamics 365|servicenow|it.?berat|it consultant|\berp\b|presales|pre-sales|solutions? consultant", "it_consulting"),
        (r"system ?administrat|systemadministrat|netzwerk|network (engineer|administrat)|cloud (engineer|architect)|it.?support|helpdesk|service desk|security (analyst|engineer|architect)|cyber|\bsoc\b|it.?sicherheit|informationssicherheit|it.?administrat", "it_ops"),
        (r"fachinformatik|software|developer|\w*entwickler|programmier|frontend|front-end|backend|back-end|full.?stack|devops|\bsre\b|site reliability|qa engineer|test automation|testautomat|\bios\b|android|mobile (engineer|developer)", "software"),
        (r"mediengestalt|grafik|graphic design|web ?design|motion design|illustrat|fotograf|photograph|redakteur|journalist|video|kommunikationsdesign", "design_media"),
        (r"marketing|\bseo\b|\bsea\b|social media|content (manager|creator|market)|\bpr\b|public relations|pressesprecher|brand manager|growth", "marketing"),
        (r"sales|vertrieb|account (executive|manager)|customer success|kundenberat|kundenservice|customer service|call ?cent|außendienst|aussendienst|key account", "sales_service"),
        (r"buchhalt|accountant|accounting|controll|steuer|\btax\b|audit|jurist|lawyer|legal counsel|rechtsanwalt|compliance|treasury|finanz", "finance_legal"),
        (r"office manag|assistenz|assistant to|sekretär|einkäufer|einkauf|procurement|purchasing|sachbearbeit", "hr_admin"),
    ]
    .into_iter()
    .map(|(pattern, field)| (Regex::new(&format!("(?i){pattern}")).unwrap(), field))
    .collect()
});

/// The field of an ISCO-08 unit group, from its most specific prefix.
fn from_isco(isco: &str) -> Option<&'static str> {
    const PREFIXES: &[(&str, &str)] = &[
        // ICT
        ("2511", "it_consulting"),
        ("2512", "software"),
        ("2513", "software"),
        ("2514", "software"),
        ("2519", "software"),
        ("2521", "it_ops"),
        ("2522", "it_ops"),
        ("2523", "it_ops"),
        ("2529", "it_ops"),
        ("351", "it_ops"),
        ("352", "engineering"),
        ("1330", "it_ops"),
        ("2120", "data_ai"),
        ("2434", "sales_service"),
        // Design and media
        ("2161", "engineering"),
        ("2162", "engineering"),
        ("2163", "design_media"),
        ("2164", "engineering"),
        ("2165", "engineering"),
        ("2166", "design_media"),
        ("264", "design_media"),
        ("265", "design_media"),
        ("3431", "design_media"),
        ("3432", "design_media"),
        ("3433", "design_media"),
        ("3435", "design_media"),
        ("3434", "retail_hospitality"),
        // Marketing and sales
        ("2431", "marketing"),
        ("2432", "marketing"),
        ("1222", "marketing"),
        ("3332", "marketing"),
        ("1221", "sales_service"),
        ("2433", "sales_service"),
        ("332", "sales_service"),
        ("3334", "sales_service"),
        ("3339", "sales_service"),
        ("4222", "sales_service"),
        ("4223", "sales_service"),
        ("4225", "sales_service"),
        ("4226", "retail_hospitality"),
        ("4227", "sales_service"),
        ("4229", "sales_service"),
        ("3323", "hr_admin"),
        ("3324", "finance_legal"),
        // Business functions
        ("1211", "finance_legal"),
        ("1346", "finance_legal"),
        ("241", "finance_legal"),
        ("261", "finance_legal"),
        ("331", "finance_legal"),
        ("3411", "finance_legal"),
        ("4211", "finance_legal"),
        ("431", "finance_legal"),
        ("1212", "hr_admin"),
        ("2423", "hr_admin"),
        ("3333", "hr_admin"),
        ("334", "hr_admin"),
        ("335", "hr_admin"),
        ("41", "hr_admin"),
        ("44", "hr_admin"),
        ("54", "hr_admin"),
        ("0", "hr_admin"),
        ("11", "management"),
        ("1213", "management"),
        ("1219", "management"),
        ("2421", "management"),
        ("2422", "management"),
        ("2631", "management"),
        // Engineering, production, logistics
        ("1223", "engineering"),
        ("1323", "engineering"),
        ("214", "engineering"),
        ("215", "engineering"),
        ("311", "engineering"),
        ("1321", "production_logistics"),
        ("1322", "production_logistics"),
        ("1324", "production_logistics"),
        ("313", "production_logistics"),
        ("315", "production_logistics"),
        ("3331", "production_logistics"),
        ("432", "production_logistics"),
        ("6", "production_logistics"),
        ("7", "production_logistics"),
        ("8", "production_logistics"),
        ("91", "production_logistics"),
        ("92", "production_logistics"),
        ("93", "production_logistics"),
        ("96", "production_logistics"),
        // Health, care, social
        ("134", "health_social"),
        ("22", "health_social"),
        ("32", "health_social"),
        ("53", "health_social"),
        ("2634", "health_social"),
        ("2635", "health_social"),
        ("2636", "health_social"),
        ("341", "health_social"),
        ("342", "health_social"),
        // Education and research
        ("1345", "education_research"),
        ("211", "education_research"),
        ("213", "education_research"),
        ("23", "education_research"),
        ("2424", "education_research"),
        ("262", "education_research"),
        ("2632", "education_research"),
        ("2633", "education_research"),
        ("314", "education_research"),
        // Retail, hospitality, tourism
        ("14", "retail_hospitality"),
        ("4221", "retail_hospitality"),
        ("4224", "retail_hospitality"),
        ("51", "retail_hospitality"),
        ("52", "retail_hospitality"),
        ("94", "retail_hospitality"),
        ("95", "retail_hospitality"),
    ];
    PREFIXES.iter().filter(|(prefix, _)| isco.starts_with(prefix)).max_by_key(|(prefix, _)| prefix.len()).map(|(_, field)| *field)
}

/// The field of a job from its title and its ISCO unit group, `None` when neither says.
pub fn of(title: &str, isco: Option<&str>) -> Option<&'static str> {
    TITLE_RULES.iter().find(|(rule, _)| rule.is_match(title)).map(|(_, field)| *field).or_else(|| isco.and_then(from_isco))
}

#[derive(sea_orm::FromQueryResult)]
struct Row {
    id: i64,
    title: String,
    isco: Option<String>,
    field: Option<String>,
}

/// Sets the field of every open job by this rule, 10,000 rows at a time, writing only rows whose field changes.
/// Returns how many changed. For a new rule, run once (`werkright-api fill-fields`), later rows get theirs at ingest
/// and in the estimate pass.
pub async fn fill(db: &sea_orm::DatabaseConnection) -> Result<u64, sea_orm::DbErr> {
    use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
    let mut after = 0i64;
    let mut changed = 0;
    loop {
        let rows = Row::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id, title, isco, field FROM job_raw WHERE closed_at IS NULL AND id > $1 ORDER BY id LIMIT 10000",
            [after.into()],
        ))
        .all(db)
        .await?;
        let Some(last) = rows.last() else { break };
        after = last.id;
        // An empty string stands for no field, Postgres arrays of text here carry no nulls.
        let (ids, fields): (Vec<i64>, Vec<String>) = rows
            .iter()
            .filter_map(|r| {
                let new = of(&r.title, r.isco.as_deref()).map(str::to_string);
                (new != r.field).then(|| (r.id, new.unwrap_or_default()))
            })
            .unzip();
        if !ids.is_empty() {
            changed += db
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "UPDATE job_raw SET field = NULLIF(v.field, '') FROM unnest($1::int8[], $2::text[]) AS v(id, field) WHERE job_raw.id = v.id",
                    [ids.into(), fields.into()],
                ))
                .await?
                .rows_affected();
        }
    }
    Ok(changed)
}
