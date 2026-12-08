// Writes the wire's TypeScript types (src/wire.generated.ts) and the schemas of the messages a viewer receives and
// sends, which the receiver checks messages with (src/wire-schemas.generated.ts), from the JSON Schemas the sender's
// types make (schema/*.json). Run `npm run generate` after the schemas change.
import { readFileSync, writeFileSync } from "node:fs";
import { isDeepStrictEqual } from "node:util";
import { compile } from "json-schema-to-typescript";

import { SCRIPT_ERROR_MESSAGES } from "./scripts.errors.mjs";

const root = new URL("../", import.meta.url);
const ROOT_NAME = "Wire";
const HEADER = "// Written by scripts/generate-wire.mjs from schema/*.json. Do not edit.\n";

/** A kept document. */
function read(file) {
  return JSON.parse(readFileSync(new URL(`schema/${file}`, root), "utf8"));
}

/** `chainResponse` as `ChainResponse`. */
function typeName(name) {
  return name[0].toUpperCase() + name.slice(1);
}

const SHAPED = ["type", "$ref", "anyOf", "oneOf", "allOf", "enum", "const", "properties", "items"];

/**
 * `schema` with each subschema that says nothing of its shape, which takes any JSON, typed `unknown`:
 * json-schema-to-typescript would type it an object.
 */
function anyAsUnknown(schema) {
  if (typeof schema !== "object" || schema === null) return schema;
  const typed = { ...schema };
  if (!SHAPED.some((key) => key in typed)) typed.tsType = "unknown";
  if (typed.properties) {
    typed.properties = Object.fromEntries(
      Object.entries(typed.properties).map(([name, sub]) => [name, anyAsUnknown(sub)]),
    );
  }
  for (const key of ["anyOf", "oneOf", "allOf", "prefixItems"]) {
    if (typed[key]) typed[key] = typed[key].map(anyAsUnknown);
  }
  for (const key of ["items", "additionalProperties"]) {
    if (typeof typed[key] === "object") typed[key] = anyAsUnknown(typed[key]);
  }
  return typed;
}

/** Adds `schema` as definition `name`, which another document may hold only as the same schema. */
function define(defs, name, schema) {
  if (name in defs && !isDeepStrictEqual(defs[name], schema)) {
    throw new Error(SCRIPT_ERROR_MESSAGES.twoDefinitions(name));
  }
  defs[name] = schema;
}

const viewerDocument = read("remote-viewer.json");
const viewer = viewerDocument.schemas;
const defs = {};
for (const document of [viewer, read("remote-management.json").schemas]) {
  for (const [name, schema] of Object.entries(document)) {
    const { $defs = {}, $schema, ...own } = schema;
    for (const [defName, def] of Object.entries($defs)) define(defs, defName, def);
    define(defs, typeName(name), { ...own, title: typeName(name) });
  }
}

const typed = Object.fromEntries(Object.entries(defs).map(([name, def]) => [name, anyAsUnknown(def)]));
const types = await compile({ $defs: typed }, ROOT_NAME, {
  additionalProperties: false,
  bannerComment: "",
  unreachableDefinitions: true,
  format: true,
});
// The root only gathers the definitions, which the comments name.
const withoutRoot = types
  .replace(`export interface ${ROOT_NAME} {\n  [k: string]: unknown;\n}\n`, "")
  .replace(/\n \*\n \* This interface was referenced by `Wire`'s JSON-Schema\n \* via the `definition` "\w+"\./g, "")
  .replace(/\/\*\*\n \* This interface was referenced by `Wire`'s JSON-Schema\n \* via the `definition` "\w+"\.\n \*\/\n/g, "");
if (withoutRoot.includes(ROOT_NAME)) throw new Error(SCRIPT_ERROR_MESSAGES.rootStillNamed(ROOT_NAME));

writeFileSync(new URL("src/wire.generated.ts", root), `${HEADER}\n${withoutRoot}`);
writeFileSync(
  new URL("src/wire-schemas.generated.ts", root),
  `${HEADER}
import type { z } from "zod";

/** The version of the messages this receiver reads and sends, which the sender's \`hello\` tells. */
export const PROTOCOL_VERSION = ${viewerDocument.protocol};

/** The JSON Schema of what the sender sends a viewer. */
export const serverMessageJsonSchema: z.core.JSONSchema.JSONSchema = ${JSON.stringify(viewer.serverMessage, null, 2)};

/** The JSON Schema of what a viewer sends the sender. */
export const viewerMessageJsonSchema: z.core.JSONSchema.JSONSchema = ${JSON.stringify(viewer.viewerMessage, null, 2)};
`,
);
