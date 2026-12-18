# werkright-core

Types shared by the [werkright](https://github.com/werkright) crawler and API: a job listing as a source reports it (`RawJob`, `Pay`), the snapshot a crawler pushes per source scope (`Snapshot`), what the API answers (`IngestResult`), and the source registry format that config files use.

The crawler (`crates/sync`) and the API live in [werkright-api](https://github.com/werkright/werkright-api). Licensed AGPL-3.0-only.

`data/places.tsv` maps place names to NUTS 3 regions. It is derived from Eurostat's correspondence of local administrative units (LAU) to NUTS 2024, © European Union, reused under CC BY 4.0, and is rebuilt with `scripts/places.ts`.
