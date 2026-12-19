//! Whether a job is an IT job, from its title. The occupation codes miss most IT titles (half of them on hand
//! labelled samples: SAP, SRE, UX and AI titles land in other groups), so the site's IT filter reads the title.

use regex::Regex;
use std::sync::LazyLock;

/// Titles of IT work: development, operations, support, security, data, IT consulting, product and design of
/// software.
static YES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)
        \b(security\ (operations|engineer|analyst|architect|grc)|threat|\bsoc\b|\bgrc\b|(technical|it|application|e-health)\ support|support\ (engineer|mitarbeiter|specialist|analyst)|
        (1st|2nd|3rd|first|second|third)\ line|data\ (analyst|solutions?|architect|warehouse|governance)|\bbi\ (developer|analyst|engineer)|business\ intelligence|\b(gcp|aws|azure)\b|technical\ staff|
        (erp|crm)\ \w+|\w+\ (erp|crm)\b|software|softwar|developer|\w*entwickler|linux|embedded\ (software|linux|engineer)|system\ ?engineer|systemtechnik\w*|data\ integration|mobile\ apps?|\bbtp\b|programmier\w*|programmer|devops|devsecops|\bsre\b|site\ reliability|
        sys\ ?admin\w*|system\ ?administrat\w*|systemadministrat\w*|it[-\ ]?(administrat|support|security|sicherheit|consultant|berater|architekt|architect|projekt|project|service|spezialist|specialist|manager|leiter|lead|engineer|techniker|operations|infrastru)\w*|
        \w*informatik\w*|\bict\b|digitalisierungsmanagement|atlassian|jira|forward\ deployed|product\ engineer|quality\ assurance\ engineer|test\ ?manager|data\ (engineer|scientist|platform|architect)|machine\ learning|\bml\b|\bmlops\b|\bai\ (engineer|infrastructure|security|research)|applied\ ai|\bllm\b|\bki[-\ ](engineer|entwickl|architekt)|
        cloud|backend|back-end|frontend|front-end|full[\ -]?stack|\bios\b|android|mobile\ (engineer|developer|entwickler)|
        qa\ (engineer|automation|tester)|test\ ?automati\w*|software\ ?test\w*|
        \bsap\b|dynamics\ 365|salesforce|servicenow|
        netzwerk\w*|network\ (engineer|administrat)|nätverk\w*|cyber\w*|information\ (security|assurance)|informationssicherheit|penetration|
        datenbank\w*|database|\bdba\b|
        (solutions?|software|enterprise|cloud|it|lead|systems?)\ architect|
        \bux\b|\bui\b|product\ design\w*|design\ system|
        (1st|2nd|first|second)[\ -]level|helpdesk|help\ desk|service\ ?desk|
        kubernetes|\bjava\b|python|\.net\b|c\+\+|golang|\brust\b|react|angular|typescript|\bphp\b|
        webentwick\w*|web\ developer|web\ designer|research\ (engineer|scientist)|quantitative\ developer|founding\ engineer|staff\ engineer|principal\ engineer|platform\ engineer|security\ engineer|
        product\ (manager|owner)|scrum\ master)",
    )
    .unwrap()
});

/// Titles that read technical but are other trades: engineering outside IT, sales, automation, care.
static NO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)
        sales\ engineer|vertrieb|account\ (manager|executive)|commissioning|propulsion|avionic|civil|mechani\w*|maschinen\w*|polymechani\w*|
        process\ engineer|projectengineer|elektro\w*|electrical|financial|finance|marketing\ intern|content\ writer|case\ analyst|terminierer|
        cnc|\bsps\b|plc|gebäudeautomation|\bmsr\b|verpleeg\w*|pflege\w*|ausbildung\ zum\ (maschinen|anlagen)|schülerpraktikum|graphic",
    )
    .unwrap()
});

/// Upper case only: "IT-ERP-Betreuer", "Data & AI", "KI-Projekte", never the English word "it".
static UPPER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(IT|AI|KI)\b").unwrap());

pub fn is_it(title: &str) -> bool {
    !NO.is_match(title) && (YES.is_match(title) || UPPER.is_match(title))
}
