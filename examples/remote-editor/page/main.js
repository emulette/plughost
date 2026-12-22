// The example's page: the management API and the example's own paths over fetch, and the receiver package for the
// editor's picture, its input, the preview's sound and the plugin's menus, panels and windows.
import {
  createRemoteSession,
  createWindowDrag,
  headerCovered,
  headerStrip,
  menuPlacement,
} from "plughost-remote-receiver";

import { PAGE_ERRORS } from "./page.errors.js";

const $ = (id) => document.getElementById(id);

/** An element with attributes, properties starting with `on`, and children. */
function h(tag, props = {}, ...children) {
  const element = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (value === undefined || value === null || value === false) continue;
    if (key.startsWith("on")) element.addEventListener(key.slice(2), value);
    else if (key === "style") Object.assign(element.style, value);
    else if (key === "className") element.className = value;
    else element.setAttribute(key, value === true ? "" : value);
  }
  element.append(...children.flat().filter((child) => child !== null && child !== undefined));
  return element;
}

const config = await (await fetch("/example/config")).json();

/** Calls the management API or the example's paths; a refusal throws with the server's message. */
async function api(method, path, body) {
  const init = { method, headers: { Authorization: `Bearer ${config.key}` } };
  if (body !== undefined) {
    if (body instanceof Blob || body instanceof ArrayBuffer) init.body = body;
    else {
      init.body = JSON.stringify(body);
      init.headers["Content-Type"] = "application/json";
    }
  }
  const response = await fetch(path, init);
  if (!response.ok) {
    const problem = await response.json().catch(() => null);
    throw new Error(problem?.error ?? PAGE_ERRORS.refused(method, path, response.status));
  }
  const type = response.headers.get("Content-Type") ?? "";
  if (type.includes("json")) return response.json();
  if (type.startsWith("audio/")) return response.blob();
  return null;
}

const page = {
  plugins: [],
  files: [],
  chains: [],
  renders: [],
  filter: "",
  /** The file the preview starts with. */
  file: null,
  /** The chain before a session opens: the plugins' IDs and names. */
  draft: [],
  /** The open session: its number, the chain the server tells and the receiver's session. */
  session: null,
  selected: null,
  saveName: "",
  busy: false,
};

function say(text, error = false) {
  const status = $("status");
  status.textContent = text;
  status.className = error ? "error" : "";
}

/** Runs `work`, telling a failure, with the page's buttons off meanwhile. */
async function act(work) {
  page.busy = true;
  render();
  try {
    await work();
  } catch (error) {
    say(error.message, true);
  } finally {
    page.busy = false;
    render();
  }
}

async function refresh() {
  const listed = await api("GET", "/example/files");
  page.files = listed.files;
  page.chains = listed.chains;
  page.renders = listed.renders;
  if (!page.files.includes(page.file)) page.file = page.files[0] ?? null;
}

const FORMATS = { vst3: "VST3", "audio-unit": "AU", clap: "CLAP" };
const pluginName = (listed) => `${listed.name} (${FORMATS[listed.plugin.format] ?? listed.plugin.format})`;

// ---- The session ----

async function openSession(slots, stereoFrom) {
  const opened = await api("POST", "/sessions", {
    chain: { slots, stereoFrom },
    file: page.file,
  });
  const id = opened.session;
  const remote = createRemoteSession({
    video: $("picture"),
    getToken: async () => {
      const admission = await api("POST", `/sessions/${id}/token`);
      return {
        signalingUrl: new URL("/rtc", location.href).href,
        token: admission.token,
        iceServers: admission.iceServers,
        iceTransportPolicy: config.relay ? "relay" : "all",
      };
    },
    checkSession: async () => {
      const { sessions } = await api("GET", "/sessions");
      return sessions.some((session) => session.session === id);
    },
  });
  page.session = { id, chain: opened, remote };
  page.selected = null;
  sessionStatus = null;
  shownNote = null;
  // What the chain bar and the plugin list draw from the receiver's state: whether the chain may change, and the
  // Reconnect button.
  let barDrawn = null;
  remote.subscribe(() => {
    const state = remote.getState();
    const bar = `${state.chainChangeable} ${Boolean(state.lost || state.otherProtocol)}`;
    if (bar !== barDrawn) {
      barDrawn = bar;
      renderChainBar();
      renderPlugins();
    }
    renderTransport();
    renderStage();
    renderStatus();
  });
  $("picture").focus();
}

async function close() {
  const { id, remote } = page.session;
  remote.close();
  page.session = null;
  await api("DELETE", `/sessions/${id}`).catch(() => null);
  say(`Closed session ${id}`);
}

/** Changes the open session's chain and keeps what the server tells of it. */
async function change(method, path, body) {
  const { id } = page.session;
  page.session.chain = await api(method, `/sessions/${id}${path}`, body);
  if (page.session.chain.refused) {
    const { slot, input, output } = page.session.chain.refused;
    say(`The plugin in slot ${slot + 1} refused ${input} in, ${output} out`, true);
  }
}

async function saveChain(name) {
  const { id, chain } = page.session;
  const states = chain.plugins.map((_, slot) => ({ chain: name, slot }));
  const confirmed = await api("POST", `/sessions/${id}/confirm`, { states });
  await api("PUT", `/example/chains/${encodeURIComponent(name)}`, confirmed);
  await refresh();
  say(`Saved the chain as ${name}`);
}

function openSaved(saved) {
  const slots = saved.chain.states.map((state, slot) => ({
    plugin: state.plugin,
    state: { chain: saved.name, slot },
    bypass: state.bypass,
  }));
  return openSession(slots, saved.chain.stereoFrom);
}

async function renderChain(name) {
  say(`Rendering the files through ${name}…`);
  const rendered = await api("POST", `/example/chains/${encodeURIComponent(name)}/render`);
  await refresh();
  const failed = rendered.failed.map((failure) => `${failure.file}: ${failure.error}`);
  say(
    failed.length ? `Rendered ${rendered.rendered.length}; not ${failed.join("; ")}` : `Rendered ${rendered.rendered.length} files`,
    failed.length > 0,
  );
}

async function download(chain, name) {
  const blob = await api("GET", `/example/renders/${encodeURIComponent(chain)}/${encodeURIComponent(name)}`);
  const href = URL.createObjectURL(blob);
  h("a", { href, download: `${chain} - ${name}` }).click();
  // Safari reads the file after click() returns, so the URL stays a while.
  setTimeout(() => URL.revokeObjectURL(href), 60_000);
}

async function upload(files) {
  try {
    for (const file of files) {
      await api("PUT", `/example/files/${encodeURIComponent(file.name)}`, file);
    }
  } finally {
    // The files that went before a refusal are listed too.
    await refresh();
  }
  say(`Uploaded ${files.length} file${files.length === 1 ? "" : "s"}`);
}

// ---- Drawing ----

/** The session's condition and note the status last told, so it tells each once and keeps what an action said. */
let sessionStatus = null;
let shownNote = null;

function renderStatus() {
  const remote = page.session?.remote.getState();
  if (!remote) return;
  const [text, error] = remote.ended
    ? [`The session ended${remote.ended.reason ? ` (${remote.ended.reason})` : ""}`, true]
    : remote.otherProtocol
      ? ["The server speaks another protocol version", true]
      : remote.lost
        ? ["The connection was lost; checking the session…", true]
        : [remote.connection === "open" ? `Session ${page.session.id}` : "Connecting…", false];
  if (text !== sessionStatus) {
    sessionStatus = text;
    say(text, error);
  }
  if (remote.note && remote.note !== shownNote) {
    shownNote = remote.note;
    say(noteText(remote.note.note));
  }
}

function noteText(note) {
  switch (note.kind) {
    case "editorClosed":
      return `The editor of slot ${note.slot + 1} closed`;
    case "displayLost":
      return "The session display went away";
    case "pictureStopped":
      return "The picture stopped";
    case "openUrl":
      return `The plugin asks to open ${note.url}`;
    case "reveal":
      return `The plugin asks to show ${note.names.join(", ")}`;
    case "warning":
      return `Warning: ${note.code}`;
    default:
      return "";
  }
}

function renderFiles() {
  $("files").replaceChildren(
    ...page.files.map((name) =>
      h(
        "li",
        {},
        h("input", {
          type: "radio",
          name: "file",
          checked: name === page.file,
          disabled: Boolean(page.session),
          onchange: () => {
            page.file = name;
          },
        }),
        h("span", { className: "name", title: name }, name),
      ),
    ),
  );
}

function renderPlugins() {
  const filter = page.filter.toLowerCase();
  const open = page.session;
  const changeable = !open || open.remote.getState().chainChangeable;
  $("plugins").replaceChildren(
    ...page.plugins
      .filter((listed) => `${listed.vendor} ${pluginName(listed)}`.toLowerCase().includes(filter))
      .map((listed) =>
        h(
          "li",
          {},
          h("span", { className: "name", title: `${listed.vendor} ${pluginName(listed)}`.trim() }, pluginName(listed)),
          open && page.selected !== null
            ? h(
                "button",
                {
                  disabled: page.busy || !changeable,
                  onclick: () =>
                    act(() => change("PUT", `/slots/${page.selected}`, { plugin: listed.plugin })),
                },
                "Replace",
              )
            : null,
          h(
            "button",
            {
              disabled: page.busy || !changeable,
              onclick: () =>
                open
                  ? act(() =>
                      change("POST", "/slots", { slot: open.chain.plugins.length, plugin: listed.plugin }),
                    )
                  : (page.draft.push({ plugin: listed.plugin, name: pluginName(listed) }), render()),
            },
            "Add",
          ),
        ),
      ),
  );
}

function renderChains() {
  $("chains").replaceChildren(
    ...page.chains.flatMap((saved) => {
      const rendered = page.renders.find((render) => render.chain === saved.name)?.files ?? [];
      return [
        h(
          "li",
          {},
          h("span", { className: "name", title: saved.name }, saved.name),
          h(
            "button",
            { disabled: page.busy || Boolean(page.session) || !page.file, onclick: () => act(() => openSaved(saved)) },
            "Open",
          ),
          h(
            "button",
            { disabled: page.busy || page.files.length === 0, onclick: () => act(() => renderChain(saved.name)) },
            "Render",
          ),
        ),
        ...rendered.map((name) =>
          h(
            "li",
            { className: "sub" },
            h("span", { className: "name", title: name }, name),
            h("button", { onclick: () => act(() => download(saved.name, name)) }, "Download"),
          ),
        ),
      ];
    }),
  );
}

function slotButton(label, title, onclick, disabled, on = false) {
  return h("button", { title, onclick, disabled, className: on ? "on" : undefined }, label);
}

function renderChainBar() {
  const bar = $("chain-bar");
  const open = page.session;
  if (!open) {
    bar.replaceChildren(
      ...page.draft.map((slot, index) =>
        h(
          "span",
          { className: "slot" },
          h("span", { className: "slot-name" }, slot.name),
          slotButton("✕", "Remove", () => (page.draft.splice(index, 1), render()), page.busy),
        ),
      ),
      h("span", { className: "spacer" }),
      h(
        "button",
        {
          disabled: page.busy || page.draft.length === 0 || !page.file,
          title: page.file ? undefined : "Upload a WAV file first",
          onclick: () =>
            act(() => openSession(page.draft.map((slot) => ({ plugin: slot.plugin, bypass: false })), null)),
        },
        "Open",
      ),
    );
    return;
  }
  const { chain } = open;
  // While no editor is shown, `shown` names the slot whose editor was to be shown; none is highlighted.
  const shown = chain.noEditor ? null : chain.shown;
  const remote = open.remote.getState();
  const fixed = page.busy || !remote.chainChangeable;
  const last = chain.plugins.length - 1;
  bar.replaceChildren(
    ...chain.plugins.map((slot, index) =>
      h(
        "span",
        {
          className: ["slot", index === shown && "shown", slot.bypass && "off", index === page.selected && "selected"]
            .filter(Boolean)
            .join(" "),
        },
        h(
          "span",
          {
            className: "slot-name",
            title: "Show its editor; click again to pick it for Replace (one whose editor does not show is picked at once)",
            onclick: () => {
              const pick = () => {
                page.selected = page.selected === index ? null : index;
              };
              if (index === shown) {
                pick();
                render();
                return;
              }
              // A plugin whose editor does not show never becomes the shown slot, so a failed show picks it.
              act(async () => {
                try {
                  await change("POST", "/editor", { slot: index });
                } catch (error) {
                  pick();
                  throw error;
                }
              });
            },
          },
          `${index + 1}. ${slot.name}`,
        ),
        slotButton("◀", "Move left", () => act(() => change("POST", `/slots/${index}/move`, { to: index - 1 })), fixed || index === 0),
        slotButton("▶", "Move right", () => act(() => change("POST", `/slots/${index}/move`, { to: index + 1 })), fixed || index === last),
        slotButton("⏻", "Bypass", () => act(() => change("PUT", `/slots/${index}/bypass`, { bypass: !slot.bypass })), fixed, slot.bypass),
        slotButton(
          "⇉",
          "Stereo from this slot on",
          () => act(() => change("PUT", "/stereo-from", { slot: chain.stereoFrom === index ? null : index })),
          fixed,
          chain.stereoFrom === index,
        ),
        slotButton(
          "✕",
          "Remove",
          () =>
            act(async () => {
              page.selected = null;
              await change("DELETE", `/slots/${index}`);
            }),
          fixed || chain.plugins.length === 1,
        ),
      ),
    ),
    h("span", { className: "spacer" }),
    h(
      "span",
      { className: "save" },
      h("input", {
        type: "text",
        placeholder: "Chain name",
        value: page.saveName,
        oninput: (event) => {
          page.saveName = event.target.value;
        },
      }),
      h(
        "button",
        { disabled: page.busy, onclick: () => act(() => saveChain(page.saveName.trim())) },
        "Save",
      ),
    ),
    ...(remote.lost || remote.otherProtocol
      ? [h("button", { onclick: () => open.remote.reconnect() }, "Reconnect")]
      : []),
    h("button", { disabled: page.busy, onclick: () => act(close) }, "Close"),
  );
}


const clock = (value) => `${Math.floor(value / 60)}:${String(Math.floor(value % 60)).padStart(2, "0")}`;

/** The transport bar's controls, made once and updated in place, so a slider being dragged keeps its pointer. */
const transportBar = (() => {
  const call = (work) => () => page.session && work(page.session.remote, page.session.remote.getState().transport);
  let seeking = false;
  const play = h("button", {
    onclick: call(async (remote, t) => {
      if (t.playing) remote.stop();
      else if (!(await remote.play())) say(PAGE_ERRORS.noSound, true);
    }),
  });
  const position = h("input", {
    type: "range",
    min: 0,
    step: 0.01,
    // A press that moves nothing fires no change, so the slider follows playback again when the press ends.
    onpointerdown: () => {
      seeking = true;
      const released = () => {
        seeking = false;
        removeEventListener("pointerup", released);
        removeEventListener("pointercancel", released);
      };
      addEventListener("pointerup", released);
      addEventListener("pointercancel", released);
    },
    onchange: (event) => call((remote) => remote.seek(Number(event.target.value)))(),
  });
  const time = h("span");
  const loop = slotButton("Loop", "Play the file over and over", call((remote, t) => remote.loop(!t.loop)), false);
  const bypass = slotButton("Bypass", "Hear the file without the chain", call((remote, t) => remote.bypass(!t.bypass)), false);
  const before = slotButton("◀", "The file before", call((remote, t) => remote.file(t.file - 1)), false);
  const file = h("span", { className: "name" });
  const after = slotButton("▶", "The file after", call((remote, t) => remote.file(t.file + 1)), false);
  return {
    elements: [play, position, time, loop, bypass, before, file, after],
    update(t) {
      play.textContent = t.playing ? "Stop" : "Play";
      position.max = String(t.length);
      if (!seeking) position.value = String(t.position);
      time.textContent = `${clock(t.position)} / ${clock(t.end)}`;
      loop.className = t.loop ? "on" : "";
      bypass.className = t.bypass ? "on" : "";
      before.disabled = t.file === 0;
      after.disabled = t.file + 1 >= t.files;
      file.textContent = `${t.id} (${t.file + 1}/${t.files})`;
    },
  };
})();

function renderTransport() {
  const bar = $("transport");
  const transport = page.session?.remote.getState().transport;
  if (!transport) {
    bar.replaceChildren();
    return;
  }
  if (bar.childElementCount === 0) bar.replaceChildren(...transportBar.elements);
  transportBar.update(transport);
}

function windowHeader(remote, pluginWindow, region) {
  let drag = null;
  const strip = headerStrip(pluginWindow, pluginWindow, region);
  if (!strip || headerCovered(pluginWindow, strip)) return null;
  const header = h("div", {
    className: `header-strip ${pluginWindow.kind}`,
    style: { left: `${strip.left}px`, top: `${strip.top}px`, width: `${strip.width}px`, height: `${strip.height}px` },
    // The keys keep the focus, so they still go to the plugin.
    onmousedown: (event) => event.preventDefault(),
  });
  const place = (at) => {
    const moved = headerStrip(pluginWindow, at, region);
    if (moved) Object.assign(header.style, { left: `${moved.left}px`, top: `${moved.top}px`, width: `${moved.width}px` });
  };
  const point = (event) => ({ x: event.clientX, y: event.clientY });
  const grip = h("div", {
    className: "grip",
    title: "Move",
    onpointerdown: (event) => {
      if (event.button !== 0) return;
      grip.setPointerCapture(event.pointerId);
      dragging = true;
      drag = createWindowDrag(pluginWindow, region, point(event), (at) => remote.moveWindow(pluginWindow.id, at));
    },
    onpointermove: (event) => drag && place(drag.move(point(event))),
    onpointerup: (event) => {
      if (!drag) return;
      place(drag.drop(point(event)));
      drag = null;
      dragging = false;
      renderStage();
    },
    onpointercancel: () => {
      drag = null;
      dragging = false;
      renderStage();
    },
  });
  header.append(
    pluginWindow.closable ? h("button", { title: "Close", onclick: () => remote.closeWindow(pluginWindow.id) }, "✕") : null,
    grip,
  );
  return header;
}

function menuList(remote, items, path) {
  return h(
    "ul",
    {},
    items.map((item) => {
      if (item.separator) return h("li", { className: "separator" });
      const mark = item.state === "on" ? "✓" : item.state === "mixed" ? "–" : "";
      const parent = item.submenu.length > 0;
      return h(
        "li",
        {
          className: [parent && "parent", !item.enabled && "disabled"].filter(Boolean).join(" ") || undefined,
          onclick: (event) => {
            event.stopPropagation();
            if (item.enabled && !parent) remote.chooseMenu([...path, item.index]);
          },
        },
        h("span", { className: "mark" }, mark),
        item.title,
        parent ? menuList(remote, item.submenu, [...path, item.index]) : null,
      );
    }),
  );
}

function panelBox(remote, panel) {
  const chosen = new Set();
  const name = h("input", { type: "text", value: panel.name });
  const entries = h("ul", { className: "list entries" });
  const draw = () =>
    entries.replaceChildren(
      ...panel.files.map((entry) =>
        h(
          "li",
          {
            className: chosen.has(entry) ? "chosen" : undefined,
            onclick: () => {
              if (!panel.multiple) chosen.clear();
              if (chosen.has(entry)) chosen.delete(entry);
              else chosen.add(entry);
              if (panel.kind === "save") name.value = entry;
              draw();
            },
          },
          entry,
        ),
      ),
    );
  draw();
  return h(
    "div",
    { className: "panel" },
    h("h3", {}, panel.kind === "save" ? "Save" : "Open", panel.folder ? ` in ${panel.folder}` : ""),
    panel.message ? h("p", { className: "hint" }, panel.message) : null,
    entries,
    panel.omitted ? h("p", { className: "hint" }, `${panel.omitted} more entries are not listed.`) : null,
    panel.kind === "save" ? name : null,
    h(
      "div",
      { className: "actions" },
      h("button", { onclick: () => remote.answerPanel(null) }, "Cancel"),
      h(
        "button",
        {
          className: "on",
          onclick: () => remote.answerPanel(panel.kind === "save" ? [name.value] : [...chosen]),
        },
        panel.kind === "save" ? "Save" : "Open",
      ),
    ),
  );
}

/** What the overlays were last drawn from. */
let overlaysDrawn = [];
/** The open panel's box, kept while the panel stays open so a redraw keeps what was typed and chosen in it. */
let panelDrawn = { panel: null, box: null };
/** Whether a window's header is being dragged, which a redrawn header would drop. */
let dragging = false;

function renderStage() {
  const open = page.session;
  $("stage").hidden = !open;
  $("empty").hidden = Boolean(open);
  if (!open) return;
  const { remote } = open;
  const state = remote.getState();
  const video = $("picture");
  if (state.region) {
    video.style.width = `${state.region.width}px`;
    video.style.height = `${state.region.height}px`;
  }
  video.style.cursor = state.cursor;
  const drawn = [state.region, state.windows, state.menu, state.menuWindows, state.panel];
  if (dragging) return;
  if (drawn.every((value, index) => value === overlaysDrawn[index])) return;
  overlaysDrawn = drawn;
  const overlays = [];
  if (state.region) {
    // Back to front, so the front window's header is drawn on top.
    for (const pluginWindow of state.windows.slice().reverse()) {
      overlays.push(windowHeader(remote, pluginWindow, state.region));
    }
  }
  const placement = state.menu ? menuPlacement(state.menu.at, state.menuWindows) : null;
  if (state.menu && placement) {
    // A press outside the menu closes it without a choice.
    overlays.push(h("div", { className: "backdrop", onclick: () => remote.dismissMenu() }));
    for (const cover of placement.covers) {
      overlays.push(
        h("div", {
          className: "cover",
          style: { left: `${cover.x}px`, top: `${cover.y}px`, width: `${cover.w}px`, height: `${cover.h}px` },
        }),
      );
    }
    const menu = menuList(remote, state.menu.items, []);
    menu.className = "menu";
    Object.assign(menu.style, { left: `${placement.left}px`, top: `${placement.top}px`, minWidth: `${placement.minWidth}px` });
    overlays.push(menu);
  }
  if (state.panel) {
    if (panelDrawn.panel !== state.panel) panelDrawn = { panel: state.panel, box: panelBox(remote, state.panel) };
    overlays.push(panelDrawn.box);
  }
  $("overlays").replaceChildren(...overlays.filter(Boolean));
}

function render() {
  renderFiles();
  renderPlugins();
  renderChains();
  renderChainBar();
  renderTransport();
  renderStage();
}

// ---- Start ----

$("search").addEventListener("input", (event) => {
  page.filter = event.target.value;
  renderPlugins();
});
$("upload").addEventListener("change", (event) => {
  const files = [...event.target.files];
  event.target.value = "";
  act(() => upload(files));
});
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && page.session?.remote.dismissMenu()) event.preventDefault();
});

await act(async () => {
  page.plugins = (await api("GET", "/plugins")).plugins;
  await refresh();
  say(`${page.plugins.length} plugins`);
});
