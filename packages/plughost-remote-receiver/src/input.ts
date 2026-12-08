import type { ViewerMessage } from "./wire.js";

/** plughost `remote::Modifiers` bits. */
const SHIFT = 1;
const CONTROL = 2;
const OPTION = 4;
const COMMAND = 8;

/** macOS virtual key codes by `KeyboardEvent.code`. */
const KEY_CODES: Readonly<Record<string, number>> = {
  KeyA: 0,
  KeyS: 1,
  KeyD: 2,
  KeyF: 3,
  KeyH: 4,
  KeyG: 5,
  KeyZ: 6,
  KeyX: 7,
  KeyC: 8,
  KeyV: 9,
  KeyB: 11,
  KeyQ: 12,
  KeyW: 13,
  KeyE: 14,
  KeyR: 15,
  KeyY: 16,
  KeyT: 17,
  Digit1: 18,
  Digit2: 19,
  Digit3: 20,
  Digit4: 21,
  Digit6: 22,
  Digit5: 23,
  Equal: 24,
  Digit9: 25,
  Digit7: 26,
  Minus: 27,
  Digit8: 28,
  Digit0: 29,
  BracketRight: 30,
  KeyO: 31,
  KeyU: 32,
  BracketLeft: 33,
  KeyI: 34,
  KeyP: 35,
  Enter: 36,
  KeyL: 37,
  KeyJ: 38,
  Quote: 39,
  KeyK: 40,
  Semicolon: 41,
  Backslash: 42,
  Comma: 43,
  Slash: 44,
  KeyN: 45,
  KeyM: 46,
  Period: 47,
  Tab: 48,
  Space: 49,
  Backquote: 50,
  Backspace: 51,
  Escape: 53,
  NumpadDecimal: 65,
  NumpadMultiply: 67,
  NumpadAdd: 69,
  NumpadDivide: 75,
  NumpadEnter: 76,
  NumpadSubtract: 78,
  Numpad0: 82,
  Numpad1: 83,
  Numpad2: 84,
  Numpad3: 85,
  Numpad4: 86,
  Numpad5: 87,
  Numpad6: 88,
  Numpad7: 89,
  Numpad8: 91,
  Numpad9: 92,
  Home: 115,
  PageUp: 116,
  Delete: 117,
  End: 119,
  PageDown: 121,
  ArrowLeft: 123,
  ArrowRight: 124,
  ArrowDown: 125,
  ArrowUp: 126,
};

/** What AppKit reports as the characters of keys that type none. */
const KEY_CHARACTERS: Readonly<Record<string, string>> = {
  Enter: "\r",
  NumpadEnter: "\u0003",
  Tab: "\t",
  Escape: "\u001b",
  Backspace: "\u007f",
  ArrowUp: "",
  ArrowDown: "",
  ArrowLeft: "",
  ArrowRight: "",
  Delete: "",
  Home: "",
  End: "",
  PageUp: "",
  PageDown: "",
};

const MODIFIER_KEYS = ["Shift", "Control", "Alt", "Meta", "CapsLock"];

function isMac(): boolean {
  return typeof navigator !== "undefined" && /Mac/.test(navigator.userAgent);
}

function modifiers(event: MouseEvent | KeyboardEvent): number {
  let bits = 0;
  if (event.shiftKey) bits |= SHIFT;
  if (event.altKey) bits |= OPTION;
  // Ctrl elsewhere does what Command does on a Mac.
  if (isMac() ? event.metaKey : event.ctrlKey) bits |= COMMAND;
  if (isMac() && event.ctrlKey) bits |= CONTROL;
  return bits;
}

/** The last click, which a next one close in time and place counts up from. */
export interface RemoteClick {
  /** Its count: 1 for a single click, 2 for a double click and so on. */
  n: number;
  at: number;
  x: number;
  y: number;
  button: string;
}

/**
 * The count of a click at `at` (ms) and `x`, `y` (CSS pixels) with `button`,
 * after `previous`: pointer events carry no click count, so clicks within
 * 500 ms and 4 pixels of the last with the same button count up.
 */
export function countClick(
  previous: RemoteClick | null,
  click: Omit<RemoteClick, "n">,
): RemoteClick {
  const same =
    previous !== null &&
    click.button === previous.button &&
    Math.abs(click.x - previous.x) <= 4 &&
    Math.abs(click.y - previous.y) <= 4 &&
    click.at - previous.at <= 500;
  return { ...click, n: same ? previous.n + 1 : 1 };
}

/**
 * The message a key going `down` or up sends, numbered by `seq`: the
 * modifiers alone, a key AppKit knows by its virtual key code, or the text of
 * one it does not. None for a key without either.
 */
export function keyMessage(
  event: KeyboardEvent,
  down: boolean,
  seq: () => number,
): ViewerMessage | null {
  if (MODIFIER_KEYS.includes(event.key)) {
    return { t: "mods", seq: seq(), mods: modifiers(event) };
  }
  const code = KEY_CODES[event.code];
  if (code === undefined) {
    return down && event.key.length === 1
      ? { t: "text", seq: seq(), text: event.key }
      : null;
  }
  const chars =
    KEY_CHARACTERS[event.code] ?? (event.key.length === 1 ? event.key : "");
  return {
    t: "key",
    seq: seq(),
    down,
    code,
    chars,
    bare: chars,
    repeat: event.repeat,
    mods: modifiers(event),
  };
}

export interface RemoteInputHost {
  send(message: ViewerMessage): void;
  /** The session's region in points. */
  region(): { width: number; height: number };
  cursorHidden(): boolean;
  /** Closes the viewer's menu if one is open; true if it was. */
  dismissMenu(): boolean;
}

/** The input of a picture, attached by {@link attachInput}. */
export interface RemoteInput {
  /** Stops taking the picture's input. */
  detach(): void;
  /** Locks or frees the pointer for a drag as the plug-in's cursor now is. */
  updateLock(): void;
}

/**
 * Turns the picture's pointer, wheel and key events into input in region
 * points. Moves go out once per animation frame; while the plug-in hides the
 * cursor during a drag (an endless knob), the drag goes on as relative
 * motion under pointer lock.
 */
export function attachInput(
  surface: HTMLElement,
  host: RemoteInputHost,
): RemoteInput {
  return new SurfaceInput(surface, host);
}

class SurfaceInput implements RemoteInput {
  private pressed = false;
  private button: "left" | "right" = "left";
  private move: { x: number; y: number; mods: number } | null = null;
  private motion = { dx: 0, dy: 0, mods: 0, any: false };
  private click: RemoteClick | null = null;
  private seq = 0;
  private frame = 0;
  private readonly removers: (() => void)[] = [];

  constructor(
    private readonly surface: HTMLElement,
    private readonly host: RemoteInputHost,
  ) {
    const on = <K extends keyof HTMLElementEventMap>(
      type: K,
      handler: (event: HTMLElementEventMap[K]) => void,
      options?: AddEventListenerOptions,
    ) => {
      surface.addEventListener(type, handler, options);
      this.removers.push(() =>
        surface.removeEventListener(type, handler, options),
      );
    };
    on("pointerdown", (event) => this.down(event));
    on("pointermove", (event) => this.moved(event));
    on("pointerup", (event) => this.up(event));
    on("pointerleave", () => {
      if (!this.pressed && document.pointerLockElement !== surface) {
        this.move = { x: -100, y: -100, mods: 0 };
      }
    });
    on("contextmenu", (event) => event.preventDefault());
    on("wheel", (event) => this.wheel(event), { passive: false });
    on("keydown", (event) => this.key(event, true));
    on("keyup", (event) => this.key(event, false));
    on("blur", () => this.host.send({ t: "release" }));
    const tick = () => {
      this.flush();
      this.frame = requestAnimationFrame(tick);
    };
    this.frame = requestAnimationFrame(tick);
  }

  detach(): void {
    cancelAnimationFrame(this.frame);
    for (const remove of this.removers) remove();
    if (document.pointerLockElement === this.surface)
      document.exitPointerLock();
  }

  private nextSeq(): number {
    this.seq += 1;
    return this.seq;
  }

  private point(event: MouseEvent): { x: number; y: number } {
    const rect = this.surface.getBoundingClientRect();
    const region = this.host.region();
    return {
      x: ((event.clientX - rect.left) * region.width) / rect.width,
      y: ((event.clientY - rect.top) * region.height) / rect.height,
    };
  }

  private flush(): void {
    if (this.motion.any) {
      const { dx, dy, mods } = this.motion;
      this.host.send({ t: "motion", seq: this.nextSeq(), dx, dy, mods });
      this.motion = { dx: 0, dy: 0, mods: 0, any: false };
    }
    if (this.move) {
      const { x, y, mods } = this.move;
      this.host.send({
        t: "pointer",
        seq: this.nextSeq(),
        kind: "move",
        button: this.button,
        x,
        y,
        clicks: 0,
        mods,
      });
      this.move = null;
    }
  }

  private down(event: PointerEvent): void {
    event.preventDefault();
    this.surface.focus();
    if (this.host.dismissMenu()) return;
    this.surface.setPointerCapture(event.pointerId);
    this.flush();
    this.pressed = true;
    this.button = event.button === 2 ? "right" : "left";
    const { x, y } = this.point(event);
    this.click = countClick(this.click, {
      at: event.timeStamp,
      x: event.clientX,
      y: event.clientY,
      button: this.button,
    });
    this.host.send({
      t: "pointer",
      seq: this.nextSeq(),
      kind: "down",
      button: this.button,
      x,
      y,
      clicks: this.click.n,
      mods: modifiers(event),
    });
    this.updateLock();
  }

  private moved(event: PointerEvent): void {
    if (document.pointerLockElement === this.surface) {
      this.motion = {
        dx: this.motion.dx + event.movementX,
        dy: this.motion.dy + event.movementY,
        mods: modifiers(event),
        any: true,
      };
    } else {
      this.move = { ...this.point(event), mods: modifiers(event) };
    }
  }

  private up(event: PointerEvent): void {
    if (!this.pressed) return;
    this.flush();
    this.pressed = false;
    const { x, y } = this.point(event);
    this.host.send({
      t: "pointer",
      seq: this.nextSeq(),
      kind: "up",
      button: this.button,
      x,
      y,
      clicks: this.click?.n ?? 0,
      mods: modifiers(event),
    });
    this.updateLock();
  }

  private wheel(event: WheelEvent): void {
    event.preventDefault();
    const { x, y } = this.point(event);
    this.host.send({
      t: "wheel",
      seq: this.nextSeq(),
      x,
      y,
      dx: event.deltaX,
      dy: event.deltaY,
      unit: event.deltaMode === 1 ? "line" : "point",
      mods: modifiers(event),
    });
  }

  private key(event: KeyboardEvent, down: boolean): void {
    // Every key belongs to the plug-in while the picture has focus, Escape included.
    event.preventDefault();
    event.stopPropagation();
    if (down && event.key === "Escape" && this.host.dismissMenu()) return;
    const message = keyMessage(event, down, () => this.nextSeq());
    if (message) this.host.send(message);
  }

  /** A drag the plug-in hides the cursor for goes on under pointer lock. */
  updateLock(): void {
    const hidden = this.host.cursorHidden();
    const locked = document.pointerLockElement === this.surface;
    if (hidden && this.pressed && !locked) {
      void this.surface.requestPointerLock();
    } else if ((!hidden || !this.pressed) && locked) {
      document.exitPointerLock();
    }
  }
}
