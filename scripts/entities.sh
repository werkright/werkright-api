#!/usr/bin/env bash
# Regenerates crates/entity from the migrations. Never edit the entity files by hand: change a migration, run this.
# Applies every migration to a throwaway database on the dev Postgres (compose.yml), generates, drops the database.
set -euo pipefail
cd "$(dirname "$0")/.."
docker compose up -d postgres >/dev/null
until docker compose exec -T postgres pg_isready -U werkright >/dev/null 2>&1; do sleep 1; done
DB=werkright_entities
docker compose exec -T postgres psql -U werkright -d werkright -qc "drop database if exists $DB" -c "create database $DB"
URL="postgres://werkright:werkright@127.0.0.1:5442/$DB"
DATABASE_URL=$URL cargo run -q -p migration -- up
rm -f crates/entity/src/*.rs
sea-orm-cli generate entity -u "$URL" -o crates/entity/src --lib --with-serde both --date-time-crate chrono
docker compose exec -T postgres psql -U werkright -d werkright -qc "drop database $DB"
cargo fmt -p entity
echo "entities regenerated in crates/entity/src"
