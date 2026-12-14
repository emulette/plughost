import type { PointerButton, ViewerMessage, WheelStep } from "./wire.js";

/** plughost `remote::Modifiers` bits. */
const SHIFT = 1;
const CONTROL = 2;
const OPTION = 4;
const COMMAND = 8;
const CAPS_LOCK = 16;

/** `kVK_Delete`, the key Backspace is on a Mac. */
const BACKSPACE_KEY_CODE = 51;

/** The character AppKit gives for Backspace. */
const BACKSPACE_CHARACTERS = "\u007f";

/** Splits text into the characters a reader sees, which Backspace deletes one at a time; made when first needed, so a browser without one can still load the module. */
let graphemes: Intl.Segmenter | null = null;

function segmenter(): Intl.Segmenter {
  graphemes ??= new Intl.Segmenter();
  return graphemes;
}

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
  IntlBackslash: 10,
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
  Backspace: BACKSPACE_KEY_CODE,
  Escape: 53,
  F17: 64,
  NumpadDecimal: 65,
  NumpadMultiply: 67,
  NumpadAdd: 69,
  // A Mac keyboard's keypad Clear arrives as NumLock.
  NumLock: 71,
  NumpadDivide: 75,
  NumpadEnter: 76,
  NumpadSubtract: 78,
  F18: 79,
  F19: 80,
  NumpadEqual: 81,
  Numpad0: 82,
  Numpad1: 83,
  Numpad2: 84,
  Numpad3: 85,
  Numpad4: 86,
  Numpad5: 87,
  Numpad6: 88,
  Numpad7: 89,
  F20: 90,
  Numpad8: 91,
  Numpad9: 92,
  IntlYen: 93,
  IntlRo: 94,
  F5: 96,
  F6: 97,
  F7: 98,
  F3: 99,
  F8: 100,
  F9: 101,
  Lang2: 102,
  F11: 103,
  Lang1: 104,
  F13: 105,
  F16: 106,
  F14: 107,
  F10: 109,
  ContextMenu: 110,
  F12: 111,
  F15: 113,
  Help: 114,
  // Help sits where other keyboards have Insert.
  Insert: 114,
  Home: 115,
  PageUp: 116,
  Delete: 117,
  F4: 118,
  End: 119,
  F2: 120,
  PageDown: 121,
  F1: 122,
  ArrowLeft: 123,
  ArrowRight: 124,
  ArrowDown: 125,
  ArrowUp: 126,
};

/** What AppKit reports as the characters of keys that type none. */
const KEY_CHARACTERS: Readonly<Record<string, string>> = {
  // NSF1FunctionKey and on: plugins such as JUCE's read function keys by them.
  F1: "\uf704",
  F2: "\uf705",
  F3: "\uf706",
  F4: "\uf707",
  F5: "\uf708",
  F6: "\uf709",
  F7: "\uf70a",
  F8: "\uf70b",
  F9: "\uf70c",
  F10: "\uf70d",
  F11: "\uf70e",
  F12: "\uf70f",
  F13: "\uf710",
  F14: "\uf711",
  F15: "\uf712",
  F16: "\uf713",
  F17: "\uf714",
  F18: "\uf715",
  F19: "\uf716",
  F20: "\uf717",
  Help: "\uf746",
  Insert: "\uf746",
  NumLock: "\uf739",
  Enter: "\r",
  NumpadEnter: "\u0003",
  Tab: "\t",
  Escape: "\u001b",
  Backspace: BACKSPACE_CHARACTERS,
  // NSUpArrowFunctionKey and the other navigation keys' characters.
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

/** `WheelEvent.deltaMode` values, which exist only where `WheelEvent` does. */
const DOM_DELTA_LINE = 1;
const DOM_DELTA_PAGE = 2;

const MODIFIER_KEYS = ["Shift", "Control", "Alt", "AltGraph", "Meta", "CapsLock"];

/** `KeyboardEvent.keyCode` of a key an input method handles, as browsers report it. */
const COMPOSING_KEY_CODE = 229;

function isMac(): boolean {
  return typeof navigator !== "undefined" && /Mac/.test(navigator.userAgent);
}

function modifiers(event: MouseEvent | KeyboardEvent): number {
  let bits = 0;
  if (event.shiftKey) bits |= SHIFT;
  if (event.getModifierState?.("CapsLock")) bits |= CAPS_LOCK;
  // AltGr reports Control and Alt too, but only picks the character it types.
  if (event.getModifierState?.("AltGraph")) return bits;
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
 * The key's characters as AppKit's `charactersIgnoringModifiers` reports
 * them: with Shift but without the other modifiers. A browser on a Mac applies
 * Option to `key`, so a letter or digit with Option is read from where it is,
 * as a US layout places it; no browser tells the layout's own character.
 */
function bareCharacters(event: KeyboardEvent, chars: string): string {
  if (!event.altKey || !isMac()) return chars;
  if (/^Key[A-Z]$/.test(event.code)) {
    const letter = event.code.slice("Key".length);
    return event.shiftKey ? letter : letter.toLowerCase();
  }
  if (/^Digit[0-9]$/.test(event.code) && !event.shiftKey) {
    return event.code.slice("Digit".length);
  }
  return chars;
}

/**
 * The `KEY_CODES` name of the key: its `code`, or for a key without one (a
 * phone keyboard's Backspace or Enter) its `key`; none for a key AppKit has no
 * code for.
 */
function keyName(event: KeyboardEvent): string | undefined {
  if (KEY_CODES[event.code] !== undefined) return event.code;
  if (event.code === "" && KEY_CODES[event.key] !== undefined) return event.key;
  return undefined;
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
  const name = keyName(event);
  const code = name === undefined ? undefined : KEY_CODES[name];
  if (name === undefined || code === undefined) {
    return down && event.key.length === 1
      ? { t: "text", seq: seq(), text: event.key }
      : null;
  }
  const chars =
    KEY_CHARACTERS[name] ?? (event.key.length === 1 ? event.key : "");
  return {
    t: "key",
    seq: seq(),
    down,
    code,
    chars,
    bare: bareCharacters(event, chars),
    repeat: event.repeat,
    mods: modifiers(event),
  };
}

/** The button `MouseEvent.button` numbers; none for the back and forward buttons. */
export function pointerButton(button: number): PointerButton | null {
  switch (button) {
    case 0:
      return "left";
    case 1:
      return "middle";
    case 2:
      return "right";
    default:
      return null;
  }
}

/**
 * A wheel event's deltas as the sender takes them, in lines or points. A page
 * is the region's size: the picture shows the whole region.
 */
export function wheelDelta(
  event: Pick<WheelEvent, "deltaX" | "deltaY" | "deltaMode">,
  region: { width: number; height: number },
): { dx: number; dy: number; unit: WheelStep } {
  switch (event.deltaMode) {
    case DOM_DELTA_LINE:
      return { dx: event.deltaX, dy: event.deltaY, unit: "line" };
    case DOM_DELTA_PAGE:
      return {
        dx: event.deltaX * region.width,
        dy: event.deltaY * region.height,
        unit: "point",
      };
    default:
      return { dx: event.deltaX, dy: event.deltaY, unit: "point" };
  }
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
  /** Locks or frees the pointer for a drag as the plugin's cursor now is. */
  updateLock(): void;
}

/**
 * Turns the picture's pointer, wheel and key events into input in region
 * points. Moves go out once per animation frame; while the plugin hides the
 * cursor during a drag (an endless knob), the drag goes on as relative
 * motion under pointer lock. Keys go through a hidden textarea placed after
 * the picture, which takes the focus when the picture is pressed or focused:
 * a browser composes text with an input method only in an editable element.
 * What the input methods and keyboards without key codes (a phone's) write
 * in it goes to the plugin as typed text, and what they take back as
 * Backspace, since some build a syllable by replacing the text before it.
 */
export function attachInput(
  surface: HTMLElement,
  host: RemoteInputHost,
): RemoteInput {
  return new SurfaceInput(surface, host);
}

/** Whether a key belongs to the input method composing text, which the browser must be left to handle. */
function composingKey(event: KeyboardEvent): boolean {
  return event.isComposing || event.keyCode === COMPOSING_KEY_CODE;
}

/** The hidden element the keys go through, there to give the browser's input method an editable target. */
function keySink(surface: HTMLElement): HTMLTextAreaElement {
  const sink = document.createElement("textarea");
  // It holds the focus in the picture's place, so it goes by the picture's name.
  const label = surface.getAttribute("aria-label");
  if (label !== null) sink.setAttribute("aria-label", label);
  sink.setAttribute("autocomplete", "off");
  sink.setAttribute("autocapitalize", "off");
  sink.setAttribute("autocorrect", "off");
  sink.spellcheck = false;
  sink.tabIndex = -1;
  Object.assign(sink.style, {
    position: "fixed",
    width: "1px",
    height: "1px",
    padding: "0",
    border: "0",
    opacity: "0",
    resize: "none",
    overflow: "hidden",
    pointerEvents: "none",
  });
  return sink;
}

class SurfaceInput implements RemoteInput {
  private readonly sink: HTMLTextAreaElement;
  /** Keys the plugin was told are down, by name, whose release it must hear even if an input method takes it. */
  private readonly downKeys = new Map<string, Extract<ViewerMessage, { t: "key" }>>();
  private composing = false;
  /** The sink's text the plugin was sent; an edit of it goes out as Backspace and text. */
  private typedText = "";
  private refocusing = false;
  private pressed = false;
  private button: PointerButton = "left";
  /** Where the pointer last was in region points, for a press the browser cancels. */
  private at = { x: 0, y: 0 };
  private readonly touchAction: string;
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
    this.sink = keySink(surface);
    // A touch drag is the plugin's, not the page's scroll or zoom, which would cancel it.
    this.touchAction = surface.style.touchAction;
    surface.style.touchAction = "none";
    const listen =
      (target: HTMLElement) =>
      <K extends keyof HTMLElementEventMap>(
        type: K,
        handler: (event: HTMLElementEventMap[K]) => void,
        options?: AddEventListenerOptions,
      ) => {
        target.addEventListener(type, handler, options);
        this.removers.push(() =>
          target.removeEventListener(type, handler, options),
        );
      };
    const on = listen(surface);
    on("pointerdown", (event) => this.down(event));
    on("pointermove", (event) => this.moved(event));
    on("pointerup", (event) => this.up(event));
    // The browser took the press away (a gesture, an alert): the plugin hears it released where the pointer last was.
    on("pointercancel", () => this.cancelled());
    on("lostpointercapture", () => this.cancelled());
    on("pointerleave", () => {
      if (!this.pressed && document.pointerLockElement !== surface) {
        this.move = { x: -100, y: -100, mods: 0 };
      }
    });
    on("contextmenu", (event) => event.preventDefault());
    on("wheel", (event) => this.wheel(event), { passive: false });
    on("focus", () => this.focusKeys(null));
    const { sink } = this;
    const onSink = listen(sink);
    onSink("keydown", (event) => this.key(event, true));
    onSink("keyup", (event) => this.key(event, false));
    onSink("compositionstart", () => {
      this.composing = true;
    });
    onSink("compositionend", () => {
      this.composing = false;
      this.sendEdit();
    });
    // Besides a composition's end: a phone keyboard's letters, an emoji picker, dictation, a paste from the menu.
    onSink("input", (event) => {
      if (!(event as InputEvent).isComposing) this.sendEdit();
    });
    onSink("blur", () => {
      if (this.refocusing) return;
      this.downKeys.clear();
      this.forgetTyped();
      this.host.send({ t: "release" });
    });
    surface.after(sink);
    if (document.activeElement === surface) this.focusKeys(null);
    const tick = () => {
      this.flush();
      this.frame = requestAnimationFrame(tick);
    };
    this.frame = requestAnimationFrame(tick);
  }

  detach(): void {
    cancelAnimationFrame(this.frame);
    for (const remove of this.removers) remove();
    // The picture takes the focus back, for the input attached to it next.
    if (document.activeElement === this.sink)
      this.surface.focus({ preventScroll: true });
    this.sink.remove();
    this.surface.style.touchAction = this.touchAction;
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

  /**
   * Gives the key sink the focus, at `at` in the page, where an input method
   * shows its candidates; for none, where it last was, or the picture's corner.
   */
  private focusKeys(at: { x: number; y: number } | null): void {
    const { style } = this.sink;
    if (at !== null || style.left === "") {
      const corner = this.surface.getBoundingClientRect();
      const place = at ?? { x: corner.left, y: corner.top };
      style.left = `${place.x}px`;
      style.top = `${place.y}px`;
    }
    this.sink.focus({ preventScroll: true });
  }

  private down(event: PointerEvent): void {
    event.preventDefault();
    if (this.composing) {
      // Leaving the sink makes the browser commit the composition, so its text goes before the press.
      this.refocusing = true;
      this.sink.blur();
      this.refocusing = false;
    }
    // The press may move the plugin's caret away from the typed text.
    this.forgetTyped();
    this.focusKeys({ x: event.clientX, y: event.clientY });
    if (this.host.dismissMenu()) return;
    const button = pointerButton(event.button);
    if (button === null) return;
    this.surface.setPointerCapture(event.pointerId);
    this.flush();
    this.pressed = true;
    this.button = button;
    const { x, y } = this.point(event);
    this.at = { x, y };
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
      this.at = this.point(event);
      this.move = { ...this.at, mods: modifiers(event) };
    }
  }

  private up(event: PointerEvent): void {
    this.release(this.point(event), modifiers(event));
  }

  private cancelled(): void {
    this.release(this.at, 0);
  }

  private release(at: { x: number; y: number }, mods: number): void {
    if (!this.pressed) return;
    this.flush();
    this.pressed = false;
    this.host.send({
      t: "pointer",
      seq: this.nextSeq(),
      kind: "up",
      button: this.button,
      x: at.x,
      y: at.y,
      clicks: this.click?.n ?? 0,
      mods,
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
      ...wheelDelta(event, this.host.region()),
      mods: modifiers(event),
    });
  }

  private key(event: KeyboardEvent, down: boolean): void {
    if (composingKey(event)) {
      // A key the input method composes with is its own, and the composed text
      // goes when it ends; the plugin still hears the modifiers change and the
      // release of a key it was told is down, or they would stay held for it.
      const name = keyName(event);
      const released = !down && name !== undefined && this.downKeys.has(name);
      if (!MODIFIER_KEYS.includes(event.key) && !released) return;
    } else if (this.sinkTakes(event)) {
      return;
    } else {
      // Every other key belongs to the plugin while the keys have focus, Escape included.
      event.preventDefault();
      event.stopPropagation();
      if (down && event.key === "Escape" && this.host.dismissMenu()) return;
    }
    const message = keyMessage(event, down, () => this.nextSeq());
    if (message === null) return;
    if (message.t === "key") {
      const name = keyName(event) ?? event.code;
      if (down) {
        this.downKeys.set(name, message);
        // The key may move the plugin's caret away from the typed text.
        this.forgetTyped();
      } else if (!this.downKeys.delete(name)) {
        return;
      }
    }
    // A Mac browser fires no keyup for a key released while Command is down, so Command's release releases them.
    if (message.t === "mods" && !down && event.key === "Meta" && isMac()) {
      this.releaseKeys(message.mods);
    }
    this.host.send(message);
  }

  /** Tells the plugin every key it was told is down came up. */
  private releaseKeys(mods: number): void {
    for (const held of this.downKeys.values()) {
      this.host.send({ ...held, seq: this.nextSeq(), down: false, repeat: false, mods });
    }
    this.downKeys.clear();
  }

  /**
   * Whether the sink takes a key and sends what it writes: one without a key
   * code, as a phone keyboard's letters are, and Backspace over typed text.
   * An iPhone's Korean keyboard builds a syllable by deleting the letter
   * before it and writing the two joined, so that letter must be in the sink.
   */
  private sinkTakes(event: KeyboardEvent): boolean {
    if (MODIFIER_KEYS.includes(event.key)) return false;
    if (keyName(event) === undefined) return true;
    return keyName(event) === "Backspace" && this.typedText !== "";
  }

  /** Sends the plugin the sink's edit of the typed text: Backspace for each character gone from its end, then the new ones. */
  private sendEdit(): void {
    const before = Array.from(segmenter().segment(this.typedText), (part) => part.segment);
    const after = Array.from(segmenter().segment(this.sink.value), (part) => part.segment);
    let kept = 0;
    while (kept < before.length && kept < after.length && before[kept] === after[kept]) {
      kept += 1;
    }
    for (let gone = kept; gone < before.length; gone += 1) {
      for (const down of [true, false]) {
        this.host.send({
          t: "key",
          seq: this.nextSeq(),
          down,
          code: BACKSPACE_KEY_CODE,
          chars: BACKSPACE_CHARACTERS,
          bare: BACKSPACE_CHARACTERS,
          repeat: false,
          mods: 0,
        });
      }
    }
    const text = after.slice(kept).join("");
    if (text) this.host.send({ t: "text", seq: this.nextSeq(), text });
    this.typedText = this.sink.value;
  }

  /** Empties the sink, whose text the plugin's caret has moved away from. */
  private forgetTyped(): void {
    this.sink.value = "";
    this.typedText = "";
  }

  /** A drag the plugin hides the cursor for goes on under pointer lock. */
  updateLock(): void {
    const hidden = this.host.cursorHidden();
    const locked = document.pointerLockElement === this.surface;
    if (hidden && this.pressed && !locked) {
      // A browser that refuses the lock leaves the drag in absolute moves.
      Promise.resolve(this.surface.requestPointerLock()).catch(() => undefined);
    } else if ((!hidden || !this.pressed) && locked) {
      document.exitPointerLock();
    }
  }
}
