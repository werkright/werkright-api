// Builds crates/core/data/places.tsv (country, place key, NUTS 3 code) from Eurostat's LAU to NUTS correspondence
// (EU-27, EFTA and candidate countries, CC BY 4.0):
//   curl -LO https://ec.europa.eu/eurostat/documents/345175/501971/EU-27-LAU-2024-NUTS-2024.xlsx
//   bun scripts/places.ts EU-27-LAU-2024-NUTS-2024.xlsx
// Keys are folded like `werkright_core::region::key`. A key that names several places in one country keeps the one
// with the most people, so "Frankfurt" is Frankfurt am Main and not Frankfurt (Oder).
import * as XLSX from "xlsx";

// English and other common names of the big cities, which the LAU list only has in the national language.
const EXONYMS: Record<string, Record<string, string>> = {
  DE: { munich: "münchen", cologne: "köln", nuremberg: "nürnberg", hanover: "hannover", brunswick: "braunschweig" },
  AT: { vienna: "wien" },
  CH: { geneva: "genève", genf: "genève", lucerne: "luzern", berne: "bern", basle: "basel", zurich: "zürich" },
  IT: { rome: "roma", milan: "milano", turin: "torino", naples: "napoli", florence: "firenze", venice: "venezia" },
  CZ: { prague: "praha" },
  PL: { warsaw: "warszawa", cracow: "kraków", krakow: "kraków" },
  PT: { lisbon: "lisboa" },
  DK: { copenhagen: "københavn" },
  BE: { brussels: "bruxelles", brussel: "bruxelles", antwerp: "antwerpen", ghent: "gent" },
  NL: { "the hague": "'s-gravenhage", "den haag": "'s-gravenhage" },
  RO: { bucharest: "bucuresti" },
  EL: { athens: "athina" },
};

const FOLD: Record<string, string> = { ß: "ss", æ: "ae", œ: "oe", ø: "o", đ: "d", ł: "l", ı: "i" };

export function key(s: string): string {
  return s
    .toLowerCase()
    .replace(/[ßæœøđłı]/g, (c) => FOLD[c])
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .replace(/[^\p{L}\p{N}]+/gu, " ")
    .trim();
}

// "Stuttgart, Landeshauptstadt" and "Frankfurt am Main" also answer to "Stuttgart" and "Frankfurt".
function names(raw: string): string[] {
  const full = raw.trim();
  const base = full.split(",")[0].replace(/\s*\(.*\)\s*$/, "").trim();
  const short = base.split(/\s+(?:am|an der|im|in der|ob der|bei|a\.|i\.|an|in)\s+/)[0];
  return [full, base, short];
}

const wb = XLSX.read(await Bun.file(process.argv[2]).arrayBuffer());
const best = new Map<string, { nuts: string; pop: number }>();
const put = (country: string, name: string, nuts: string, pop: number) => {
  const k = key(name);
  if (k.length < 2) return;
  const id = `${country}\t${k}`;
  const was = best.get(id);
  if (!was || pop > was.pop) best.set(id, { nuts, pop });
};

for (const sheet of wb.SheetNames) {
  if (!/^[A-Z]{2}$/.test(sheet)) continue;
  const rows = XLSX.utils.sheet_to_json(wb.Sheets[sheet], { header: 1 }) as unknown[][];
  // Greek NUTS codes start with EL, ISO 3166 says GR.
  const country = sheet === "EL" ? "GR" : sheet;
  const cities = new Map<string, { nuts: string; pop: number }>();
  for (const r of rows.slice(1)) {
    const nuts = String(r[0] ?? "");
    if (!/^[A-Z]{2}[0-9A-Z]{3}$/.test(nuts)) continue;
    const pop = Number(r[6]) || 0;
    for (const n of [...names(String(r[3] ?? "")), ...names(String(r[4] ?? ""))]) put(country, n, nuts, pop);
    const city = String(r[11] ?? "").replace(/\s*\(greater city\)\s*$/, "");
    if (city) {
      const was = cities.get(city);
      if (!was || pop > was.pop) cities.set(city, { nuts, pop });
    }
  }
  for (const [city, at] of cities) {
    for (const part of city.split(/\s*(?:\/|–| - )\s*/)) for (const n of names(part)) put(country, n, at.nuts, at.pop);
  }
  for (const [alias, name] of Object.entries(EXONYMS[sheet] ?? {})) {
    const at = best.get(`${country}\t${key(name)}`);
    if (at) put(country, alias, at.nuts, at.pop + 1);
    else console.error(`exonym ${alias} -> ${name} not found in ${country}`);
  }
}

const lines = [...best].map(([id, at]) => `${id}\t${at.nuts}`).sort();
await Bun.write(new URL("../crates/core/data/places.tsv", import.meta.url), lines.join("\n") + "\n");
console.log(`${lines.length} place keys`);
