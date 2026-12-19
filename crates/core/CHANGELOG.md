# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.0](https://github.com/werkright/werkright-api/compare/werkright-core-v0.3.0...werkright-core-v0.4.0) - 2026-12-19

### Other

- One card per employer job across places, no open applications, and the IT column for the IT filter
- IT jobs by title (tech::is_it), stored as it in the job record with rules version 8. Title words for development, operations, support, security, data, IT and ERP consulting, product and design of software, with other engineering, sales, automation and care excluded. On 500 hand labelled titles it never saw, 90 percent precision and 75 percent recall, where the occupation codes reach 81 and 51
- Pay read from the description when the source states none (text_pay), job rules version 8. A pay word next to an amount with a currency, the full time figure of part time ads first, amounts for bonuses, commission, benefits or net pay skipped, part time hours scaled to full time, and a yearly figure outside 9k to 400k EUR dropped. Pay carries from description. On the export it fills 6.9 percent of jobs without pay (AT, DE and GB most) and lands within 15 percent of the stated figure on 88 percent of priced ads
- Job groups join company spellings and description copies, and keep different cities apart
- NHS contract words: staff bank, locum, secondment and contingent worker read as fixed term, bank as temporary when it is the whole type value (Deutsche Bank stays a bank), work placement as internship, voluntary and various contract options dropped quietly; job rules version 6
- UK regions: ITL 3 areas (the ONS successor of NUTS, same code shape) for UK jobs from the ONS place index, the ONS district to ITL lookup and OS Code-Point Open postcode districts (Open Government Licence v3.0), a UK postcode in a location decides before its place names; job rules version 5
- Job groups: the job rules key every ad by title and company (dedup_key, rules version 4), a pass every 15 minutes groups the keys found at several sources (one ad per source, a country or city in common, no conflicting level, contract or working time, the employer's ad leading) and points members at their lead (dup_of); the list and its counts show one card per job, every card names the other sources and the job page lists every source's ad

## [0.3.0](https://github.com/werkright/werkright-api/compare/werkright-core-v0.2.0...werkright-core-v0.3.0) - 2026-12-18

### Added

- job records drop repeated countries and locations
- long delta runs store batches every minute, only the last snapshot moves the scope's since marker, placeholder employment words dropped quietly
- site specs are stored in the API as revisions with pin and rollback, werkright-sync specs push publishes them and runs read the active ones

### Other

- Contract, working time and seniority as plain nullable columns of job_raw, set from the derived record by ingest and the rules pass (rules version 3 fills stored jobs), with one partial index of open jobs on freelance and the three columns including countries, so counts per filter value run as an index only scan
- NUTS 3 region of every job from Eurostat's municipality list (EU, EFTA and candidate countries, CC BY 4.0, data/places.tsv built by scripts/places.ts): each location read part by part within the job's countries, postcodes skipped, spelled out umlauts folded; feste anstellung reads as permanent; job rules version 2 (dev coverage DE 89 %, CH 86 %, FR 81 %, AT 72 %)
- Seniority level (stated, else from the title: junior to executive) and the fewest years of experience a description asks for, stored by the job rules and returned with every job
- Job rules with a version: the API applies werkright_core::rules to every job it stores and stamps rules_version, and after every start re-derives stored jobs on an older version in the background (throttled), so a rule change reaches every job without a manual backfill and a sync on an older image can never store stale values
- Contract for jobs that name none: freelance platforms, marketplaces and vetted networks carry projects (source prior freelance), and a type field naming only the working time implies employment (contract_from implied), applied after the source prior
- Health lists the sources of the active specs that never finished a run as stale: a run that dies before reporting left its source invisible
- Contract filter: GET /v1/jobs?contract= (ContractKind) on an expression index; contract kind also read from outright phrases in the description, employer applicant systems (site kind ats or career-site) count as permanent when nothing else says, contract_from records the origin (stated, title, description, source), derived fields are recomputed on every pass
- Health alerts: the API checks every source's health every 15 minutes and mails one digest when sources turn broken or stale or recover (lettre over SMTP, WR_SMTP_HOST, WR_SMTP_USER, WR_SMTP_PASSWORD, WR_ALERT_TO), source_alert remembers what was told so each change is mailed once; without SMTP settings the digest goes to the log
- Source health: werkright-sync reports every run (scopes, jobs, kept, failed scopes with kind and message, start error) to /internal/runs, kept 30 days in source_run, so a run's outcome survives the next deploy; /internal/health and werkright-sync health judge each source from its last 7 days: broken (last two runs failed), stale (no run for twice the interval), flaky (failed runs, the latest passed), ok; a run that finds nothing at all counts as failed, and boards failing in each of the last three runs are listed as candidates for excluded
- Contract kind and working time from the stated type and the title, pay checked against its period (monthly sent as yearly, hourly as monthly, yearly in thousands) with a full time yearly figure by country conventions, freelance and pay_yearly read them, werkright-api backfill applies the rules to stored jobs
- Employment types read the words inside a value (longest phrase first, hyphens and underscores as spaces), so fulltime permanent, full-time - permanent or unbefristeter arbeitsvertrag map instead of being dropped; contract and employment count only as a whole value; seniority, place of work and not stated values drop quietly. 93% of yesterday's dropped values now map or drop quietly
- Workplace and PayPeriod enums in werkright-core, records drop values outside them, the API returns them typed
- JOIN's dual studies is an apprenticeship
- Return core Pay and percentiles only from the minimum sample, flow arguments come from sitedriver RunOptions
- release v0.2.0 ([#3](https://github.com/werkright/werkright-api/pull/3))

## [0.2.0](https://github.com/werkright/werkright-api/compare/werkright-core-v0.1.2...werkright-core-v0.2.0) - 2026-12-16

### Added

- [**breaking**] snapshots carry kept ids and a partial flag, delta sources expire by age, internal scopes endpoint for the crawler

## [0.1.2](https://github.com/werkright/werkright-api/compare/werkright-core-v0.1.1...werkright-core-v0.1.2) - 2026-12-16

### Added

- German employment words Indeed uses (Befristeter Vertrag, Berufsausbildung, Studentenjob, Minijob, Freie Mitarbeit, Duales Studium)

## [0.1.1](https://github.com/werkright/werkright-api/compare/werkright-core-v0.1.0...werkright-core-v0.1.1) - 2026-12-16

### Added

- werkright-core lives here now, with the job record rules (employment types)

## [0.1.0](https://github.com/werkright/werkright-sync/releases/tag/werkright-core-v0.1.0) - 2026-12-16

### Other

- Publish the shared types as werkright-core on crates.io
- Crawler that reads job sources and pushes snapshots to the API
