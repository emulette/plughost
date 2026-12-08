import assert from "node:assert/strict";
import { test } from "node:test";

import { createWindowDrag, headerCovered, headerStrip, menuPlacement } from "../dist/index.js";

const region = { width: 800, height: 600 };
const dialog = { id: 1, kind: "dialog", x: 100, y: 50, w: 300, h: 200, closable: true, front: [] };

test("a dialog's header covers its title bar, cut to the region", () => {
  assert.deepEqual(headerStrip(dialog, { x: 100, y: 50 }, region), {
    left: 100,
    top: 50,
    width: 300,
    height: 28,
  });
  assert.deepEqual(headerStrip(dialog, { x: -100, y: 590 }, region), {
    left: 0,
    top: 572,
    width: 200,
    height: 28,
  });
  assert.equal(headerStrip(dialog, { x: -300, y: 50 }, region), null);
});

test("a popup's header sits above it unless that leaves the region", () => {
  const popup = { ...dialog, kind: "popup" };

  assert.equal(headerStrip(popup, { x: 100, y: 50 }, region)?.top, 22);
  assert.equal(headerStrip(popup, { x: 100, y: 10 }, region)?.top, 10);
});

test("a window in front hides the header only where they overlap", () => {
  const strip = headerStrip(dialog, { x: 100, y: 50 }, region);
  const over = { ...dialog, front: [{ x: 350, y: 60, w: 100, h: 100 }] };
  const beside = { ...dialog, front: [{ x: 400, y: 60, w: 100, h: 100 }] };

  assert.equal(headerCovered(over, strip), true);
  assert.equal(headerCovered(beside, strip), false);
});

test("a menu shows where it opened, or over its root window, covering every menu window", () => {
  const windows = [
    { x: 300, y: 120, w: 150, h: 80 },
    { x: 200, y: 100, w: 180, h: 240 },
  ];

  assert.deepEqual(menuPlacement({ x: 10, y: 20, width: 90 }, windows), {
    left: 10,
    top: 20,
    minWidth: 90,
    covers: windows,
  });
  assert.deepEqual(menuPlacement(null, windows), {
    left: 200,
    top: 100,
    minWidth: 180,
    covers: windows,
  });
  assert.equal(menuPlacement(null, []), null);
});

test("a dragged window keeps enough of itself in the region to be grabbed again", () => {
  const told = [];
  const drag = createWindowDrag(dialog, region, { x: 150, y: 60 }, (at) => told.push(at));

  assert.deepEqual(drag.move({ x: -1000, y: -1000 }), { x: -236, y: 0 });
  assert.deepEqual(drag.drop({ x: 2000, y: 2000 }), { x: 736, y: 572 });
  assert.deepEqual(told, [
    { x: -236, y: 0 },
    { x: 736, y: 572 },
  ]);
});

test("a drag tells the server at most every 50 ms and its drop only where it was not told", (t) => {
  let now = 0;
  t.mock.method(performance, "now", () => now);
  const told = [];
  const drag = createWindowDrag(dialog, region, { x: 150, y: 60 }, (at) => told.push(at));

  drag.move({ x: 160, y: 60 });
  now = 49;
  drag.move({ x: 170, y: 60 });
  now = 50;
  drag.move({ x: 180, y: 60 });
  drag.drop({ x: 180, y: 60 });
  const again = createWindowDrag(dialog, region, { x: 150, y: 60 }, (at) => told.push(at));
  again.move({ x: 190, y: 60 });
  now = 60;
  again.move({ x: 200, y: 60 });
  again.drop({ x: 200, y: 60 });

  assert.deepEqual(told, [
    { x: 110, y: 50 },
    { x: 130, y: 50 },
    { x: 140, y: 50 },
    { x: 150, y: 50 },
  ]);
});
