# werkright-core

Types shared by the [werkright](https://github.com/werkright) crawler and API: a job listing as a source reports it (`RawJob`, `Pay`), the snapshot a crawler pushes per source scope (`Snapshot`), what the API answers (`IngestResult`), and the source registry format that config files use.

The crawler (`crates/sync`) and the API live in [werkright-api](https://github.com/werkright/werkright-api). Licensed AGPL-3.0-only.

## Data

The files in `data/` are derived once from public lists and committed. The code that derived them is in the git history (`scripts/` at 409f042).

- `places.tsv`, place names to NUTS 3 regions, from Eurostat's [correspondence of local administrative units to NUTS 2024](https://ec.europa.eu/eurostat/documents/345175/501971/EU-27-LAU-2024-NUTS-2024.xlsx), © European Union, reused under CC BY 4.0. A name several places share means the one with the most people.
- `places-gb.tsv`, UK place names and postcode districts to ITL 3 areas, from the ONS [district to ITL lookup](https://hub.arcgis.com/api/download/v1/items/6b9e75300d464335a4164b3da52f5ba1/csv?redirect=true&layers=0) (2025), the ONS [Index of Place Names](https://www.arcgis.com/sharing/rest/content/items/208d9884575647c29f0dd5a1184e711a/data) (July 2024) and OS Code-Point Open. Contains public sector information licensed under the Open Government Licence v3.0. Contains OS data © Crown copyright and database right.
- `places-nl-ie.tsv`, Dutch and Irish towns and Irish counties `places.tsv` lacks to NUTS 3 regions, from [GeoNames](https://www.geonames.org) (December 2026), CC BY 4.0. A Dutch town takes the region of its municipality, an Irish one that of its county, a name of towns in several regions is left out.
- `places-south.tsv`, French, Spanish, Italian, Belgian and Portuguese towns, provinces and islands `places.tsv` lacks to NUTS 3 regions, from [GeoNames](https://www.geonames.org) (January 2027), CC BY 4.0. A town takes the region most of its five nearest known neighbours share, a name in several regions is left out.
- `cities.tsv`, the country of a city name `places.tsv` does not know or places wrongly, from [GeoNames](https://www.geonames.org) cities15000, CC BY 4.0. The bigger city wins, among similar ones the country most job ads mean, and an empty country marks a name that stays open.
- `legal-forms.txt`, the active legal forms of the EU, EFTA, the UK and the US, from GLEIF's [ISO 20275 code list](https://www.gleif.org/en/about-lei/code-lists/iso-20275-entity-legal-forms-code-list) v1.6 (CC0).
