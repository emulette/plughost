// Fails when a package in package-lock.json, development tools included, is under a license the
// repository's cargo-deny policy does not allow, so the Rust and npm sides keep one policy.
import { readFileSync } from "node:fs";

import { SCRIPT_ERROR_MESSAGES } from "./scripts.errors.mjs";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const allowList = /^allow = \[([^\]]*)\]/m.exec(read("../../../deny.toml"))?.[1];
if (allowList === undefined) throw new Error(SCRIPT_ERROR_MESSAGES.noLicenseAllowList);
const allowed = new Set([...allowList.matchAll(/"([^"]+)"/g)].map((match) => match[1]));
// argparse, which the type generator's YAML reader takes, is under the Python Software
// Foundation's license: permissive, keeping its notice, and used only to build.
const exceptions = new Map([["argparse", new Set(["PSF-2.0", "Python-2.0"])]]);

const lock = JSON.parse(read("../package-lock.json"));
const refused = [];
for (const [path, entry] of Object.entries(lock.packages)) {
  if (path === "") continue;
  const name = path.slice(path.lastIndexOf("node_modules/") + "node_modules/".length);
  const license = entry.license ?? "";
  const takes = (id) => allowed.has(id) || (exceptions.get(name)?.has(id) ?? false);
  const met = license
    .replace(/[()]/g, "")
    .split(" OR ")
    .some((choice) => choice.split(" AND ").every((id) => takes(id.trim())));
  if (!met) refused.push(`${name}@${entry.version}: ${license || "no license"}`);
}
if (refused.length > 0) throw new Error(SCRIPT_ERROR_MESSAGES.licensesRefused(refused));
process.stdout.write(`${Object.keys(lock.packages).length - 1} packages are under allowed licenses\n`);
