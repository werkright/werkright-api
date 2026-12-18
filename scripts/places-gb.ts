// Builds crates/core/data/places-gb.tsv (GB, place key or postcode district, ITL 3 code) for the United Kingdom, which
// left Eurostat's lists in 2020. ITL (International Territorial Levels) is the ONS successor of NUTS with the same
// shape (TLI32, TLI3, TLI), so NUTS 2 and 1 stay the code's first four and three characters. Sources, all Open
// Government Licence v3.0 (Contains public sector information licensed under the Open Government Licence v3.0,
// Contains OS data © Crown copyright and database right):
//   ONS Local Authority District (April 2025) to LAU1 to ITL3 to ITL2 to ITL1 (January 2025) Lookup in the UK
//     https://hub.arcgis.com/api/download/v1/items/6b9e75300d464335a4164b3da52f5ba1/csv?redirect=true&layers=0
//   ONS Index of Place Names in Great Britain (July 2024), IPN_GB_2024.csv
//     https://www.arcgis.com/sharing/rest/content/items/208d9884575647c29f0dd5a1184e711a/data
//   OS Code-Point Open, one CSV per postcode area
//     https://api.os.uk/downloads/v1/products/CodePointOpen/downloads?area=GB&format=CSV&redirect
//   bun scripts/places-gb.ts <itl.csv> <IPN_GB_2024.csv> <Code-Point Open Data/CSV dir>
// The place index has no population, so a name that several places share keeps the most important kind of place
// (a local authority over a county over a built-up area over a parish over a locality, wards never), then the ITL 3
// area most of them lie in. A postcode district (DN15) is the ITL 3 area most of its postcodes lie in.
import { readdirSync } from "fs";
import { join } from "path";

// Folded like werkright_core::region::key (copied from places.ts, which runs on import).
const FOLD: Record<string, string> = { ß: "ss", æ: "ae", œ: "oe", ø: "o", đ: "d", ł: "l", ı: "i" };
function key(s: string): string {
  return s
    .toLowerCase()
    .replace(/[ßæœøđłı]/g, (c) => FOLD[c])
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .replace(/[^\p{L}\p{N}]+/gu, " ")
    .trim();
}

const RANK: Record<string, number> = { UA: 6, MD: 6, NMD: 6, LONB: 6, CA: 6, CTY: 5, CTYLT: 5, CTYHIST: 4, BUA: 3, PAR: 2, COM: 2, LOC: 1 };
// Names that mean the whole of a city split over several ITL 3 areas, read as its centre.
const CENTRE: Record<string, string> = { london: "Westminster", "city of london": "City of London" };

function csv(text: string): string[][] {
  const rows: string[][] = [];
  for (const line of text.split(/\r?\n/)) {
    if (!line) continue;
    const cells: string[] = [];
    let cur = "";
    let quoted = false;
    for (let i = 0; i < line.length; i++) {
      const c = line[i];
      if (quoted) {
        if (c === '"' && line[i + 1] === '"') (cur += '"'), i++;
        else if (c === '"') quoted = false;
        else cur += c;
      } else if (c === '"') quoted = true;
      else if (c === ",") cells.push(cur), (cur = "");
      else cur += c;
    }
    cells.push(cur);
    rows.push(cells);
  }
  return rows;
}

const [itlFile, ipnFile, cpoDir] = process.argv.slice(2);
const itl = csv((await Bun.file(itlFile).text()).replace(/^\uFEFF/, ""));
const head = itl[0];
const col = (name: string) => head.indexOf(name);
const ladCode = new Map<string, string>();
const ladName = new Map<string, string>();
for (const r of itl.slice(1)) {
  ladCode.set(r[col("LAD25CD")], r[col("ITL325CD")]);
  ladName.set(key(r[col("LAD25NM")]), r[col("ITL325CD")]);
}
const itlOf = (code: string, name: string) => ladCode.get(code) ?? ladName.get(key(name));

const out = new Map<string, string>();
const best = new Map<string, { rank: number; votes: Map<string, number> }>();
const vote = (name: string, code: string | undefined, rank: number) => {
  const k = key(name);
  if (!code || k.length < 2) return;
  const was = best.get(k);
  if (!was || rank > was.rank) best.set(k, { rank, votes: new Map([[code, 1]]) });
  else if (rank === was.rank) was.votes.set(code, (was.votes.get(code) ?? 0) + 1);
};

const ipn = csv(new TextDecoder("latin1").decode(await Bun.file(ipnFile).arrayBuffer()));
const ih = ipn[0];
const at = (name: string) => ih.indexOf(name);
for (const r of ipn.slice(1)) {
  const rank = RANK[r[at("descnm")]];
  if (!rank) continue;
  vote(r[at("place23nm")], itlOf(r[at("lad23cd")], r[at("lad23nm")]), rank);
}
// Every district under its own name (Northern Ireland is not in the place index), and each part of a joined name
// ("Armagh City, Banbridge and Craigavon").
for (const r of itl.slice(1)) {
  const name = r[col("LAD25NM")];
  for (const part of [name, ...name.split(/,| and /)]) vote(part.trim(), r[col("ITL325CD")], 7);
}
for (const [k, b] of best) out.set(k, [...b.votes].sort((a, z) => z[1] - a[1])[0][0]);
for (const [alias, lad] of Object.entries(CENTRE)) {
  const code = ladName.get(key(lad));
  if (code) out.set(alias, code);
  else console.error(`centre ${alias} -> ${lad} not found`);
}

let districts = 0;
for (const file of readdirSync(cpoDir).filter((f) => f.endsWith(".csv"))) {
  const votes = new Map<string, Map<string, number>>();
  for (const r of csv(await Bun.file(join(cpoDir, file)).text())) {
    const outward = r[0].replace(/\s+/g, " ").trim().split(" ")[0]?.toLowerCase();
    const code = ladCode.get(r[8]);
    if (!outward || !code) continue;
    const v = votes.get(outward) ?? new Map();
    v.set(code, (v.get(code) ?? 0) + 1);
    votes.set(outward, v);
  }
  for (const [outward, v] of votes) {
    out.set(outward, [...v].sort((a, z) => z[1] - a[1])[0][0]);
    districts++;
  }
}

const lines = [...out].map(([k, code]) => `GB\t${k}\t${code}`).sort();
await Bun.write(new URL("../crates/core/data/places-gb.tsv", import.meta.url), lines.join("\n") + "\n");
console.log(`${lines.length} GB keys, ${districts} postcode districts`);
