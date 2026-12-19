// Builds crates/core/data/legal-forms.txt (one legal form per line, folded like `werkright_core::dedup::fold`) from
// GLEIF's ISO 20275 Entity Legal Forms code list (CC0), the legal forms of every jurisdiction in their local language
// and transliterated, with their abbreviations:
//   curl -LO https://www.gleif.org/lei-data/code-lists/iso-20275-entity-legal-forms-code-list/2026-02-19-elf-code-list-v1.6.csv
//   bun scripts/legal-forms.ts 2026-02-19-elf-code-list-v1.6.csv
// Only active forms of the EU, EFTA, the UK and the US (whose forms foreign companies carry in our ads). The list has
// gaps (no Swiss GmbH or AG abbreviation, some missing separators), `dedup.legal_forms` in data/vocab/common.yml adds
// them.
import { readFileSync, writeFileSync } from "node:fs";

const COUNTRIES = new Set(
  "AT BE BG CY CZ DE DK EE ES FI FR GR HR HU IE IT LT LU LV MT NL PL PT RO SE SI SK IS LI NO CH GB US".split(" "),
);

/** At most this many words: longer names never stand in a company name. */
const MAX_WORDS = 6;

const FOLD: Record<string, string> = { ß: "ss", æ: "ae", œ: "oe", ø: "o", đ: "d", ł: "l", ı: "i" };

function fold(s: string): string {
  const lower = [...s.toLowerCase()].map((c) => FOLD[c] ?? c).join("");
  return lower
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .split(/[^\p{L}\p{N}]+/u)
    .filter(Boolean)
    .join(" ");
}

/** One CSV record per line, fields in double quotes with "" for a quote. */
function parse(line: string): string[] {
  const out: string[] = [];
  let field = "";
  let quoted = false;
  for (let i = 0; i < line.length; i++) {
    const c = line[i];
    if (quoted) {
      if (c === '"' && line[i + 1] === '"') {
        field += '"';
        i++;
      } else if (c === '"') quoted = false;
      else field += c;
    } else if (c === '"') quoted = true;
    else if (c === ",") {
      out.push(field);
      field = "";
    } else field += c;
  }
  out.push(field);
  return out;
}

const path = process.argv[2];
if (!path) throw new Error("usage: bun scripts/legal-forms.ts <elf code list csv>");
const [header, ...rows] = readFileSync(path, "utf8").split(/\r?\n/).filter(Boolean);
const col = (name: string) => parse(header).indexOf(name);
const at = {
  country: col("Country Code (ISO 3166-1)"),
  local: col("Entity Legal Form name Local name"),
  transliterated: col("Entity Legal Form name Transliterated name (per ISO 01-140-10)"),
  abbreviations: col("Abbreviations Local language"),
  abbreviationsLatin: col("Abbreviations transliterated"),
  status: col("ELF Status ACTV/INAC"),
};
const forms = new Set<string>();
for (const line of rows) {
  const r = parse(line);
  if (r[at.status] !== "ACTV" || !COUNTRIES.has(r[at.country])) continue;
  const names = [r[at.local], r[at.transliterated], ...r[at.abbreviations].split(";"), ...r[at.abbreviationsLatin].split(";")];
  for (const name of names) {
    const form = fold(name);
    if (form && form.split(" ").length <= MAX_WORDS) forms.add(form);
  }
}
const out = new URL("../crates/core/data/legal-forms.txt", import.meta.url);
writeFileSync(out, [...forms].sort().join("\n") + "\n");
console.log(`${forms.size} legal forms written`);
