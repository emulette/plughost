/** The height of an AppKit title bar, in points: a window header covers a dialog's. */
const TITLE_BAR_HEIGHT = 28;

/** How much of a moved window's width stays in the region, in points, so its header can be grabbed again. */
const KEEP_IN_REGION = 64;

/** How often a drag tells the plugin server where the window goes. */
const MOVE_SEND_MS = 50;

export interface RemotePoint {
  x: number;
  y: number;
}

export interface RemoteSize {
  width: number;
  height: number;
}

/** A frame in region points from the region's top-left corner. */
export interface RemoteFrame {
  x: number;
  y: number;
  w: number;
  h: number;
}

/**
 * A window the plugin opened, titled (`dialog`) or borderless (`popup`),
 * that the viewer moves and closes for a person: input cannot reach a title
 * bar the window server tracks.
 */
export interface RemoteWindow extends RemoteFrame {
  id: number;
  kind: "dialog" | "popup";
  /**
   * Whether it has a close button: the viewer offers to close it only then,
   * as `closeWindow` does nothing to a window without one.
   */
  closable: boolean;
  /** The frames of the windows in front of it, which hide what they overlap. */
  front: RemoteFrame[];
}

/** Where a window's header shows, in region points. */
export interface RemoteStrip {
  left: number;
  top: number;
  width: number;
  height: number;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}

/**
 * Where the header of `pluginWindow` at `at` shows, kept inside the region:
 * over a dialog's title bar, above a borderless popup so it hides none of
 * it. None when the window lies wholly beside the region.
 */
export function headerStrip(
  pluginWindow: RemoteWindow,
  at: RemotePoint,
  region: RemoteSize,
): RemoteStrip | null {
  const left = Math.max(0, at.x);
  const width = Math.min(region.width, at.x + pluginWindow.w) - left;
  if (width <= 0) return null;
  const top =
    pluginWindow.kind === "popup" && at.y >= TITLE_BAR_HEIGHT
      ? at.y - TITLE_BAR_HEIGHT
      : at.y;
  return {
    left,
    top: clamp(top, 0, region.height - TITLE_BAR_HEIGHT),
    width,
    height: TITLE_BAR_HEIGHT,
  };
}

/** Whether a window in front of `pluginWindow` hides its header at `strip`, which would then take clicks meant for that window. */
export function headerCovered(
  pluginWindow: RemoteWindow,
  strip: RemoteStrip,
): boolean {
  return pluginWindow.front.some(
    (frame) =>
      frame.x < strip.left + strip.width &&
      strip.left < frame.x + frame.w &&
      frame.y < strip.top + strip.height &&
      strip.top < frame.y + frame.h,
  );
}

/** A menu the plugin opened, drawn by the viewer, and where its window is in region points. */
export interface RemoteMenuAt {
  x: number;
  y: number;
  width: number;
}

/** Where the viewer draws a menu, and the plugin's menu windows it covers meanwhile. */
export interface RemoteMenuPlacement {
  left: number;
  top: number;
  minWidth: number;
  covers: RemoteFrame[];
}

/**
 * Where the viewer draws the menu the plugin opened at `at`, or over its
 * root menu window when the menu named no frame. The real menu cannot be
 * chosen by input, so every menu window is covered. None without a place.
 */
export function menuPlacement(
  at: RemoteMenuAt | null,
  menuWindows: RemoteFrame[],
): RemoteMenuPlacement | null {
  // AppKit may open a submenu in front of the root menu, which is the back-most window.
  const root = menuWindows.at(-1);
  if (at) {
    return { left: at.x, top: at.y, minWidth: at.width, covers: menuWindows };
  }
  if (root) {
    return { left: root.x, top: root.y, minWidth: root.w, covers: menuWindows };
  }
  return null;
}

/** A window's header being dragged. */
export interface RemoteWindowDrag {
  /** Where the window is with the pointer at `pointer` (CSS pixels); the server is told at most every 50 ms. */
  move(pointer: RemotePoint): RemotePoint;
  /** Where the window ends up with the pointer let go at `pointer`; the server is told unless it was the last told. */
  drop(pointer: RemotePoint): RemotePoint;
}

/**
 * Starts dragging `pluginWindow` by its header with the pointer at `pointer`.
 * The window stays in the region far enough for its header to be grabbed
 * again; `moveTo` tells the server where it goes. A drag left without a drop
 * leaves the window where it was last told.
 */
export function createWindowDrag(
  pluginWindow: RemoteWindow,
  region: RemoteSize,
  pointer: RemotePoint,
  moveTo: (at: RemotePoint) => void,
): RemoteWindowDrag {
  const origin = { x: pluginWindow.x, y: pluginWindow.y };
  let sent = origin;
  let sentAt = -Infinity;
  const place = (at: RemotePoint): RemotePoint => ({
    x: clamp(
      origin.x + at.x - pointer.x,
      KEEP_IN_REGION - pluginWindow.w,
      region.width - KEEP_IN_REGION,
    ),
    y: clamp(origin.y + at.y - pointer.y, 0, region.height - TITLE_BAR_HEIGHT),
  });
  return {
    move(at) {
      const placed = place(at);
      const now = performance.now();
      if (now - sentAt >= MOVE_SEND_MS) {
        moveTo(placed);
        sent = placed;
        sentAt = now;
      }
      return placed;
    },
    drop(at) {
      const placed = place(at);
      if (placed.x !== sent.x || placed.y !== sent.y) moveTo(placed);
      return placed;
    },
  };
}
