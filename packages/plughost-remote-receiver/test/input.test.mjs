import assert from "node:assert/strict";
import { test } from "node:test";

import { connectionState } from "../dist/connection.js";
import { countClick, keyMessage, pointerButton, wheelDelta } from "../dist/input.js";

/** A key event as a browser off a Mac gives it. */
function key(fields) {
  return {
    key: "",
    code: "",
    repeat: false,
    isComposing: false,
    shiftKey: false,
    altKey: false,
    ctrlKey: false,
    metaKey: false,
    ...fields,
  };
}

const sent = (fields) => keyMessage(key(fields), true, () => 1);

test("a page of wheel goes as the region's size in points", () => {
  const region = { width: 800, height: 600 };
  assert.deepEqual(wheelDelta({ deltaX: 0.5, deltaY: -1, deltaMode: 2 }, region), {
    dx: 400,
    dy: -600,
    unit: "point",
  });
  assert.deepEqual(wheelDelta({ deltaX: 0, deltaY: 3, deltaMode: 1 }, region), {
    dx: 0,
    dy: 3,
    unit: "line",
  });
  assert.deepEqual(wheelDelta({ deltaX: 0, deltaY: 12, deltaMode: 0 }, region), {
    dx: 0,
    dy: 12,
    unit: "point",
  });
});

test("the middle button is the middle button, and back and forward are none", () => {
  assert.equal(pointerButton(0), "left");
  assert.equal(pointerButton(1), "middle");
  assert.equal(pointerButton(2), "right");
  assert.equal(pointerButton(3), null);
  assert.equal(pointerButton(4), null);
});

/** Runs `body` as on a Mac, whose browsers apply Option to `key`. */
function onMac(body) {
  const real = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  Object.defineProperty(globalThis, "navigator", {
    value: { userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)" },
    configurable: true,
  });
  try {
    body();
  } finally {
    Object.defineProperty(globalThis, "navigator", real);
  }
}

test("bare characters on a Mac keep Shift and leave Option out", () => {
  onMac(() => {
    assert.equal(sent({ key: "ø", code: "KeyO", altKey: true }).bare, "o");
    assert.equal(sent({ key: "Ø", code: "KeyO", altKey: true, shiftKey: true }).bare, "O");
    assert.equal(sent({ key: "¡", code: "Digit1", altKey: true }).bare, "1");
    assert.equal(sent({ key: "Dead", code: "KeyE", altKey: true }).bare, "e");
    assert.equal(sent({ key: "A", code: "KeyA", shiftKey: true }).bare, "A");
    assert.equal(sent({ key: "ø", code: "KeyO", altKey: true }).chars, "ø");
  });
});

test("bare characters off a Mac are the key's, which Alt does not change", () => {
  assert.equal(sent({ key: "a", code: "KeyQ", altKey: true }).bare, "a");
});

test("keys of other keyboards and the function row have their Mac key codes", () => {
  const codes = {
    F1: 122,
    F5: 96,
    F12: 111,
    F13: 105,
    F20: 90,
    IntlBackslash: 10,
    IntlYen: 93,
    IntlRo: 94,
    Lang1: 104,
    Lang2: 102,
    NumpadEqual: 81,
    NumLock: 71,
    Insert: 114,
    Help: 114,
    ContextMenu: 110,
  };
  for (const [code, expected] of Object.entries(codes)) {
    const message = sent({ key: code, code });
    assert.equal(message.t, "key", code);
    assert.equal(message.code, expected, code);
  }
});

test("function keys carry the characters AppKit gives them", () => {
  assert.equal(sent({ key: "F1", code: "F1" }).chars, "\uf704");
  assert.equal(sent({ key: "F20", code: "F20" }).bare, "\uf717");
  assert.equal(sent({ key: "Insert", code: "Insert" }).chars, "\uf746");
  assert.equal(sent({ key: "Clear", code: "NumLock" }).chars, "\uf739");
  assert.equal(sent({ key: "ContextMenu", code: "ContextMenu" }).chars, "");
});

test("arrow and navigation keys carry the characters AppKit gives them", () => {
  const characters = {
    ArrowUp: "\uf700",
    ArrowDown: "\uf701",
    ArrowLeft: "\uf702",
    ArrowRight: "\uf703",
    Delete: "\uf728",
    Home: "\uf729",
    End: "\uf72b",
    PageUp: "\uf72c",
    PageDown: "\uf72d",
  };
  for (const [code, expected] of Object.entries(characters)) {
    const message = sent({ key: code, code });
    assert.equal(message.chars, expected, code);
    assert.equal(message.bare, expected, code);
  }
});

test("a connection that lost its path for a while is not closed", () => {
  assert.equal(connectionState("disconnected"), null);
  assert.equal(connectionState("connecting"), null);
  assert.equal(connectionState("connected"), "open");
  assert.equal(connectionState("failed"), "closed");
  assert.equal(connectionState("closed"), "closed");
});

test("clicks close together in time and place with one button count up", () => {
  const first = countClick(null, { at: 1000, x: 10, y: 10, button: "left" });
  const second = countClick(first, { at: 1400, x: 13, y: 7, button: "left" });
  const third = countClick(second, { at: 1800, x: 10, y: 10, button: "left" });

  assert.deepEqual([first.n, second.n, third.n], [1, 2, 3]);
  assert.equal(countClick(third, { at: 2300, x: 14, y: 6, button: "left" }).n, 4);
  assert.equal(countClick(third, { at: 2301, x: 10, y: 10, button: "left" }).n, 1);
  assert.equal(countClick(third, { at: 1900, x: 15, y: 10, button: "left" }).n, 1);
  assert.equal(countClick(third, { at: 1900, x: 10, y: 10, button: "right" }).n, 1);
});

test("AltGr picks the character it types, and the plugin hears no Command or Option with it", () => {
  const message = sent({
    key: "@",
    code: "KeyQ",
    ctrlKey: true,
    altKey: true,
    getModifierState: (modifier) => modifier === "AltGraph",
  });
  assert.equal(message.mods, 0);
  assert.equal(message.chars, "@");
  assert.equal(keyMessage(key({ key: "AltGraph", code: "AltRight", ctrlKey: true, altKey: true }), true, () => 1).t, "mods");
});

test("Caps Lock on is a modifier the plugin hears with each key", () => {
  const message = sent({
    key: "A",
    code: "KeyA",
    getModifierState: (modifier) => modifier === "CapsLock",
  });
  assert.equal(message.mods, 16);
});

test("a key without a code that AppKit knows by name has its key code", () => {
  assert.equal(sent({ key: "Backspace", code: "" }).code, 51);
  assert.equal(sent({ key: "Enter", code: "" }).chars, "\r");
  assert.deepEqual(sent({ key: "a", code: "" }), { t: "text", seq: 1, text: "a" });
});
