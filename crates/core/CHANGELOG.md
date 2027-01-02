# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.0](https://github.com/werkright/werkright-api/compare/werkright-core-v0.3.0...werkright-core-v0.4.0) - 2027-01-02

### Other

- Read yearly pay as yearly, find pay without a currency, show part time pay as the ad states it
- The yearly pay counts the payments the ad names, 14 in Spain below the minimum wage, 13.92 in Belgium
- A country's name in a list of places is no town
- Ireland, France, Spain, Italy, Belgium and Portugal are markets
- Regions of France, Spain, Italy, Belgium and Portugal, a place with words around it is found too
- A stored job takes a new region level, a Dutch time budget is no pay
- Dutch, French, Italian, Spanish and Portuguese internships and volunteer work are recognised by their title
- Pay stated in Dutch, French, Spanish, Italian, Swedish, Polish and Portuguese texts, in kronor and zloty too
- Dutch and Irish towns have a region
- The Netherlands and Ireland are markets, with provinces and Irish regions
- A bare contract counts as freelance only when the ad reads like a project, and agency work keeps its own type. Rules version 27
- A run counts from its start, what was published while it worked was never read. A remote job open to Europe, EMEA or worldwide counts for the markets also when its employer states a country. Rules version 26
- Remote jobs that name only a region count for the markets in it, EMEA, Europe and worldwide for all four, DACH for three, EU for Germany and Austria. Rules version 25
- The title decides about remote work, a stated share is hybrid. Rules version 24
- Fixes from the interface audit. Word searches with filters count every match, regions narrow only their own country, places show the ones that matter first, saved jobs carry the pay of their other ads, closed jobs say so, and volunteer years, school internships, casual jobs and apprenticeships get no full time estimate. Rules 23 repair broken characters, html codes, typed markup and company codes
- Places like Dresden, Munich Office, NRW and Basel, BS get their country, a list of big cities and state names settles what the place table leaves open. Of 623,000 jobs with a known country 86.6 percent are read right, before 78.6, and 0.5 wrong, before 0.8. The country is known before the pay is worked out. Rules VERSION 22
- A tenant's quarantine ends by itself. Three runs in a row with about as few jobs confirm the drop after a day, an empty list after three days, and it ends at once when the jobs are back or the board is gone. Sources without tenants and platforms with more than 15 quarantined tenants still wait for a person
- A daily check that every site's questions flow still reads its application form. werkright-sync reads up to three open jobs of different companies per site, the result is stored as flow:<site> and the owner's health mail tells after two failed checks and again on recovery. A wall that only our server meets does not count. health.schedule in the manifest sets daily, weekly or never. The check runs on the newer sitedriver, the crawler stays on its own
- A freelance project's rate is read from its text. "Tagessatz: 790 - 830 €", "Std. Satz: 80,00 EUR / Allin", "Budget: €70-€80 per hour", 396 projects without pay had one, and where a board sends "Day Rate: £300 - £350" as 300,000 a year the text wins. Flat fees and commissions stay out. Rules VERSION 21
- Freelance boards also carry jobs. An ad there that offers a "Festanstellung" in its title, or employment in a text that never speaks of freelancing, is permanent now, and an amount without a period ("150 € for every contact") is no longer an hourly rate of a freelancer. Rules VERSION 20
- High hourly rates stay hourly. Since rules VERSION 17 a stated 40 euros an hour or more became a day rate for everyone not marked freelance, and a freelance platform's jobs are only marked after the pay was read, so "56 to 63 £ / h" showed as pay per day on 700 projects and 1,000 other ads. The contract a source implies is now set before the pay, which also gives those projects the freelance year of 200 days. Only a British rate from 100 euros on in an ad that never speaks of hours is a day (supply teachers), and an employee rate of 150 and more is dropped. An inferred day goes back to the stated hour, so stored jobs repair themselves
- A title that starts with "Ausbildung" or "Lehre" is an apprenticeship. "Ausbildung Straßenbauer 2027" counted as permanent, the rule knew only "Ausbildung zum", "zur" and "als". 1,412 of 1,500 sampled titles with the word change, "Psychotherapeut in Ausbildung" stays. Rules VERSION 19
- Three one time generators are gone. scripts/places.ts, places-gb.ts and legal-forms.ts each wrote one committed data file and nothing called them since, with two CSV parsers and three copies of the Rust fold of their own. The README of core names the sources and licences of every data file, the UK and GLEIF ones stood only in the scripts
- Pay an ad caps is an upper bound. "Up to £65,000" and "bis zu 55.000 €" were read as exact pay in 4,400 open ads, the lower end is now empty as the upper one already was for "from" and "ab". The words are in the vocab files. Rules VERSION 18
- Two wrong pay labels the pay model learned from: an employee's stated hourly rate of 40 euros or more is a day rate (agency ads at 90 to 200 pounds an hour), an hourly rate only inferred that high is dropped, and pounds or francs for a job in a country paying in another currency are dropped (a recruiter's GBP 300,000 for surgeons in Singapore). Rules VERSION 17
- A title naming an internship, a working student job or an apprenticeship sets the contract over a stated permanent or full time and over the source's prior: German compounds count by their ending (Schnupperpraktikum, Schülerbetriebspraktikum, Werkstudent:in), Ausbildung only as Ausbildung zum, zur or als, staff looking after trainees (Apprenticeship Tutor, Praktikantenbetreuer) stay employees. On the dev copy about 19,700 open jobs filed as permanent. Rules VERSION 16
- A job whose source names no country gets one from its locations: a named country, a US state or Canadian province after a city, a two letter code when the place before it lies in that country, else a place the region tables know in exactly one country (big cities outside Europe with European namesakes excepted). Greenhouse, Personio boards and agency aggregators send places only, 98,000 open jobs had no country, no region and no estimate. job.countries follows the record. Rules VERSION 15
- A pay range whose ends lie more than five times apart is no range: a pay band number or an hourly rate beside a salary ("£10,574.72 - (£12.71 per hour)" became 12.71 to 10,574.72 a month), or a span that says nothing. The end that fits the stated period is the pay, otherwise the pay is dropped. 1,803 stored records, 1,572 keep a single amount. Rules VERSION 14
- Exchange rates in one in-memory store for the whole API: the ECB's euro reference rates checked hourly (Frankfurter's ECB copy when the ECB does not answer, the job rules' fixed rates until the first fetch, BGN at its fixed euro rate). Salaries convert with it and return the rate date and source. display_amount and min_stated give filters and display one rounding
- Language of every ad from its title and text (whatlang, the EU and EFTA languages, a reliable guess only), else as the source states it: RawJob language and the column job.language (migration 000003) for search's analyzer per ad. Rules VERSION 13
- Salaries convert instead of filtering by currency: the country picks the ads, every ad's yearly pay is shown in the requested currency at the rules' fixed rates, the country's own currency by default. Switzerland in GBP read only the 7 Swiss ads stating pounds
- A yearly amount with pence is never read as thousands: Talos360 sites default their salary type to Annum, so an hourly 12.71 became 12,710 a year. It now fails the yearly range and takes the hourly period. Rules VERSION 12
- IR35 status as the ad states it: RawJob ir35 (inside or outside) when the stated type, title or description names exactly one, from the English vocabulary. Rules VERSION 11
- Schema baseline replacing the 23 migrations. job_raw splits into job (the narrow table the list, counts, word search and grouping read, every filter column plain and set in Rust, freelance is contract = freelance), job_record (the record after the job rules, written by ingest and the rules backfill only) and job_model (what the estimate pass read with a release, a changed job keeps its estimate under version '' until the pass reads it again). ingest_run is dropped, source_run and source_alert reference source, varchar columns are text. The estimate pass no longer patches the record and its heads only fill what the record does not state, an abstaining head wrote NULL over stated contracts. Rules VERSION 10 takes the model values back out of stored records
- Pay text model of the release (paytext.json, paytext.bin) in the estimate pass: for jobs without pay it reads the amount the description states, normalized and checked like rule pay, stored as pay from model; period words after an amount per language in data/vocab (Italian added). The re-derive drops model pay as it drops description pay, no stored job holds any yet, so no rules version bump
- Job rules version 9: the release's heads read IT, contract, level and workplace from the ad, so the rules keep only what a source states. tech.rs goes, the title words of seniority.rs and the title and description words of contract.rs go, the stated contract and level and the working time stay. Ships with the dedup keys from data
- Dedup keys from data: legal forms from GLEIF's ISO 20275 list (2,176 forms of the EU, EFTA, UK and US, scripts/legal-forms.ts) stripped from the end of a company name after cutting it at a separator, gender markers built from per language letters and words in data/vocab, company words like Gruppe or Holding from the vocab. 7,008 of 123,670 dev keys change (gGmbH, B.V., SAS, LLP, (H/F) now stripped), so it ships with the rules version 9 bump
- Contract, working time and pay words as data, one file per language in crates/core/data/vocab (de, en, fr, nl, es, common), compiled in by vocab.rs: a new language is a new file instead of Rust literals. Identical results on 5,000 ads in every field, so no rules version bump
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
