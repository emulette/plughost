import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { z } from "zod";

import { PROTOCOL_VERSION, parseServerText } from "../dist/index.js";

const read = (path) => JSON.parse(readFileSync(new URL(path, import.meta.url), "utf8"));
const samples = read("./messages.json");
const { protocol, schemas } = read("../schema/remote-viewer.json");
const management = read("../schema/remote-management.json").schemas;
const serverMessage = z.fromJSONSchema(schemas.serverMessage);
const viewerMessage = z.fromJSONSchema(schemas.viewerMessage);
const kinds = (schema) =>
  new Set(schema.oneOf.map((message) => message.properties.t.const));

test("every kind of message the sender sends is one the contract takes and is read as itself", () => {
  const seen = new Set();
  for (const sample of samples.server) {
    assert.ok(serverMessage.safeParse(sample).success, JSON.stringify(sample));
    assert.deepEqual(parseServerText(JSON.stringify(sample)), { kind: "message", message: sample });
    seen.add(sample.t);
  }
  assert.deepEqual(seen, kinds(schemas.serverMessage));
});

test("text that is not a JSON object with a kind is not read", () => {
  for (const text of ["not json", "3", "null", "[]", "{}", JSON.stringify({ t: 3 })]) {
    assert.deepEqual(parseServerText(text), { kind: "unread" }, text);
  }
});

test("every kind of message a viewer sends is one the contract takes", () => {
  const seen = new Set();
  for (const sample of samples.viewer) {
    assert.ok(viewerMessage.safeParse(sample).success, JSON.stringify(sample));
    seen.add(sample.t);
  }
  assert.deepEqual(seen, kinds(schemas.viewerMessage));
});

test("every management body the sender makes or reads is one its schema takes", () => {
  for (const [name, sample] of Object.entries(samples.management)) {
    const parsed = z.fromJSONSchema(management[name]).safeParse(sample);
    assert.ok(parsed.success, `${name}: ${JSON.stringify(parsed.error?.issues)}`);
  }
});

test("a sender of another protocol version is told apart by its hello", () => {
  const hello = samples.server.find((sample) => sample.t === "hello");
  assert.equal(PROTOCOL_VERSION, protocol);
  assert.equal(hello.protocol, PROTOCOL_VERSION);
  const other = { t: "hello", protocol: PROTOCOL_VERSION + 1, shape: "unknown" };
  assert.deepEqual(parseServerText(JSON.stringify(other)), {
    kind: "otherProtocol",
    protocol: PROTOCOL_VERSION + 1,
  });
  const { protocol: _, ...unversioned } = hello;
  assert.deepEqual(parseServerText(JSON.stringify(unversioned)), {
    kind: "otherProtocol",
    protocol: null,
  });
});
