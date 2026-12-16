# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
