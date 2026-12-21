// Written by scripts/generate-wire.mjs from schema/*.json. Do not edit.

import type { z } from "zod";

/** The version of the messages this receiver reads and sends, which the sender's `hello` tells. */
export const PROTOCOL_VERSION = 2;

/** The JSON Schema of what the sender sends a viewer. */
export const serverMessageJsonSchema: z.core.JSONSchema.JSONSchema = {
  "$defs": {
    "Cursor": {
      "anyOf": [
        {
          "type": "string"
        },
        {
          "properties": {
            "height": {
              "description": "Its height, in points.",
              "format": "double",
              "type": "number"
            },
            "hot": {
              "description": "The hot spot, in points from the image's top-left corner.",
              "items": {
                "format": "double",
                "type": "number"
              },
              "maxItems": 2,
              "minItems": 2,
              "type": "array"
            },
            "png": {
              "description": "The PNG, in base64.",
              "type": "string"
            },
            "width": {
              "description": "Its width, in points.",
              "format": "double",
              "type": "number"
            }
          },
          "required": [
            "png",
            "width",
            "height",
            "hot"
          ],
          "type": "object"
        }
      ],
      "description": "A pointer shape: a CSS cursor name, or an image."
    },
    "EndReason": {
      "description": "Why a session ended.",
      "oneOf": [
        {
          "const": "IDLE",
          "description": "No one did anything in the session for its idle limit.",
          "type": "string"
        },
        {
          "const": "CLOSED",
          "description": "The application closed it.",
          "type": "string"
        },
        {
          "const": "SERVER_STOPPED",
          "description": "The sender stopped.",
          "type": "string"
        },
        {
          "const": "SESSION_FAILED",
          "description": "The helper's remote session broke while the session ran.",
          "type": "string"
        }
      ]
    },
    "MenuItem": {
      "description": "One item of a menu the plugin opened.",
      "properties": {
        "enabled": {
          "description": "Whether it can be chosen.",
          "type": "boolean"
        },
        "index": {
          "description": "Its place among all its menu's items, hidden ones included: `menu-choose` names items by it, as titles may be\nempty or repeat.",
          "format": "uint",
          "minimum": 0,
          "type": "integer"
        },
        "separator": {
          "description": "Whether it is a separator line.",
          "type": "boolean"
        },
        "state": {
          "$ref": "#/$defs/MenuItemState"
        },
        "submenu": {
          "description": "The items of its submenu, if it opens one.",
          "items": {
            "$ref": "#/$defs/MenuItem"
          },
          "type": "array"
        },
        "title": {
          "type": "string"
        }
      },
      "required": [
        "index",
        "title",
        "enabled",
        "state",
        "separator",
        "submenu"
      ],
      "type": "object"
    },
    "MenuItemState": {
      "oneOf": [
        {
          "const": "off",
          "description": "No mark.",
          "type": "string"
        },
        {
          "const": "on",
          "description": "A check mark.",
          "type": "string"
        },
        {
          "const": "mixed",
          "description": "A dash: some of what it stands for is on.",
          "type": "string"
        }
      ]
    },
    "PanelKind": {
      "oneOf": [
        {
          "const": "open",
          "description": "It opens files or folders.",
          "type": "string"
        },
        {
          "const": "save",
          "description": "It saves a file.",
          "type": "string"
        }
      ]
    },
    "WarningCode": {
      "description": "What went wrong in a session that runs on.",
      "oneOf": [
        {
          "const": "NOT_UNDONE",
          "description": "A change a plugin refused was not undone.",
          "type": "string"
        },
        {
          "const": "PREVIEW_NOT_STARTED",
          "description": "The preview did not start again.",
          "type": "string"
        },
        {
          "const": "VIDEO_NOT_STARTED",
          "description": "No video encoder could be made for the capture.",
          "type": "string"
        },
        {
          "const": "FILE_NOT_LOADED",
          "description": "The file a viewer chose could not be played.",
          "type": "string"
        },
        {
          "const": "EDITOR_NOT_SHOWN",
          "description": "After a refused change, the editor shown before could not be shown again.",
          "type": "string"
        },
        {
          "const": "REGION_NOT_GROWN",
          "description": "The capture's region or the chain's remote region could not grow.",
          "type": "string"
        }
      ]
    },
    "WindowInfo": {
      "description": "A window the plugin has open.",
      "properties": {
        "closable": {
          "description": "Whether it has a close button, which `window-close` presses; closing a window without one does nothing.",
          "type": "boolean"
        },
        "h": {
          "description": "Its height, in points.",
          "format": "double",
          "type": "number"
        },
        "id": {
          "description": "The window's number, which stays the same while the window exists.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "kind": {
          "$ref": "#/$defs/WindowKind"
        },
        "outside": {
          "description": "Part of the window lies outside the session's region, which is not captured.",
          "type": "boolean"
        },
        "w": {
          "description": "Its width, in points.",
          "format": "double",
          "type": "number"
        },
        "x": {
          "description": "Its left edge, in points from the region's.",
          "format": "double",
          "type": "number"
        },
        "y": {
          "description": "Its top edge, in points from the region's.",
          "format": "double",
          "type": "number"
        }
      },
      "required": [
        "id",
        "kind",
        "x",
        "y",
        "w",
        "h",
        "outside",
        "closable"
      ],
      "type": "object"
    },
    "WindowKind": {
      "oneOf": [
        {
          "const": "editor",
          "description": "The editor's own window.",
          "type": "string"
        },
        {
          "const": "menu",
          "description": "An AppKit menu.",
          "type": "string"
        },
        {
          "const": "dialog",
          "description": "A window with a title bar the plugin opened, such as a dialog.",
          "type": "string"
        },
        {
          "const": "popup",
          "description": "A borderless window the plugin opened, such as its own menu or a popup.",
          "type": "string"
        },
        {
          "const": "other",
          "description": "A window of a kind the helper reports that this sender does not know.",
          "type": "string"
        }
      ]
    }
  },
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "description": "A message to a viewer.",
  "oneOf": [
    {
      "description": "What a joining viewer gets first, and one that fell behind gets again: the session, its chain, its region, how\nmany encoded pixels a region point takes, and how long the session lives without anything a person did. The\nstate that follows it replaces what the viewer held.",
      "properties": {
        "audio": {
          "description": "Whether the preview runs.",
          "type": "boolean"
        },
        "bypass": {
          "description": "Whether each slot is off.",
          "items": {
            "type": "boolean"
          },
          "type": "array"
        },
        "editor": {
          "description": "The shown editor's number, which changes when another editor is shown.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "height": {
          "description": "The region's height, in points.",
          "format": "double",
          "type": "number"
        },
        "idleLeftMs": {
          "description": "How long, in milliseconds, of the idle limit is left now: the session ends this long from now unless a\nperson does something in it. Anything a viewer or the management API did counts, so it may be less than\nthe limit when the viewer joins.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "idleLimitMs": {
          "description": "How long, in milliseconds, the session lives without anything a person did.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "noEditor": {
          "description": "No editor is shown: the shown slot's editor closed, as when the shown slot was removed or replaced, and no\nslot's editor opened in its place. `shown` is then the slot whose editor was to be shown and `editor` the\neditor that closed, which input does not reach. Left out while an editor is shown.",
          "type": "boolean"
        },
        "plugins": {
          "description": "Each slot's plugin title, in slot order.",
          "items": {
            "type": "string"
          },
          "type": "array"
        },
        "protocol": {
          "description": "The protocol version the sender speaks: the version of the messages and audio blocks it sends and reads.",
          "format": "uint32",
          "minimum": 0,
          "type": "integer"
        },
        "scale": {
          "description": "Encoded pixels per region point.",
          "format": "double",
          "type": "number"
        },
        "session": {
          "description": "The session's number.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "shown": {
          "description": "The slot whose editor is shown.",
          "format": "uint",
          "minimum": 0,
          "type": "integer"
        },
        "stereoFrom": {
          "description": "The slot whose plugin turns a mono chain stereo.",
          "format": "uint",
          "minimum": 0,
          "type": [
            "integer",
            "null"
          ]
        },
        "t": {
          "const": "hello",
          "type": "string"
        },
        "width": {
          "description": "The region's width, in points.",
          "format": "double",
          "type": "number"
        }
      },
      "required": [
        "t",
        "protocol",
        "session",
        "plugins",
        "bypass",
        "stereoFrom",
        "shown",
        "editor",
        "audio",
        "width",
        "height",
        "scale",
        "idleLimitMs",
        "idleLeftMs"
      ],
      "type": "object"
    },
    {
      "description": "The chain or the shown editor changed.",
      "properties": {
        "audio": {
          "description": "Whether the preview runs.",
          "type": "boolean"
        },
        "bypass": {
          "description": "Whether each slot is off.",
          "items": {
            "type": "boolean"
          },
          "type": "array"
        },
        "editor": {
          "description": "The shown editor's number, which changes when another editor is shown.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "noEditor": {
          "description": "No editor is shown: the shown slot's editor closed, as when the shown slot was removed or replaced, and no\nslot's editor opened in its place. `shown` is then the slot whose editor was to be shown and `editor` the\neditor that closed, which input does not reach. Left out while an editor is shown.",
          "type": "boolean"
        },
        "plugins": {
          "description": "Each slot's plugin title, in slot order.",
          "items": {
            "type": "string"
          },
          "type": "array"
        },
        "shown": {
          "description": "The slot whose editor is shown.",
          "format": "uint",
          "minimum": 0,
          "type": "integer"
        },
        "stereoFrom": {
          "description": "The slot whose plugin turns a mono chain stereo.",
          "format": "uint",
          "minimum": 0,
          "type": [
            "integer",
            "null"
          ]
        },
        "t": {
          "const": "chain",
          "type": "string"
        }
      },
      "required": [
        "t",
        "plugins",
        "bypass",
        "stereoFrom",
        "shown",
        "editor",
        "audio"
      ],
      "type": "object"
    },
    {
      "description": "The region grew to this size.",
      "properties": {
        "height": {
          "format": "double",
          "type": "number"
        },
        "t": {
          "const": "region",
          "type": "string"
        },
        "width": {
          "format": "double",
          "type": "number"
        }
      },
      "required": [
        "t",
        "width",
        "height"
      ],
      "type": "object"
    },
    {
      "description": "The windows the plugin has open, front to back.",
      "properties": {
        "t": {
          "const": "windows",
          "type": "string"
        },
        "windows": {
          "items": {
            "$ref": "#/$defs/WindowInfo"
          },
          "type": "array"
        }
      },
      "required": [
        "t",
        "windows"
      ],
      "type": "object"
    },
    {
      "description": "The pointer's shape over the editor.",
      "properties": {
        "hidden": {
          "description": "The plugin hid the pointer, as for a drag that turns a knob without end, or set one with nothing to see.",
          "type": "boolean"
        },
        "shape": {
          "$ref": "#/$defs/Cursor"
        },
        "t": {
          "const": "cursor",
          "type": "string"
        }
      },
      "required": [
        "t",
        "shape",
        "hidden"
      ],
      "type": "object"
    },
    {
      "description": "The main thread's loops nest `depth` deep: a modal window, menu or panel runs while it is not 0.",
      "properties": {
        "depth": {
          "format": "uint32",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "nested",
          "type": "string"
        }
      },
      "required": [
        "t",
        "depth"
      ],
      "type": "object"
    },
    {
      "description": "The plugin opened a menu, which the viewer draws; `frame` is its window's `[x, y, width, height]`.",
      "properties": {
        "frame": {
          "description": "Null when its window did not show within half a second of the menu opening.",
          "items": {
            "format": "double",
            "type": "number"
          },
          "maxItems": 4,
          "minItems": 4,
          "type": [
            "array",
            "null"
          ]
        },
        "items": {
          "description": "Its items, hidden ones left out.",
          "items": {
            "$ref": "#/$defs/MenuItem"
          },
          "type": "array"
        },
        "menu": {
          "description": "The menu's number, which `menu-choose` and `menu-close` name it by.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "menu-opened",
          "type": "string"
        }
      },
      "required": [
        "t",
        "menu",
        "items",
        "frame"
      ],
      "type": "object"
    },
    {
      "description": "The menu closed: an item was chosen, it was closed, its session ended, or it stayed open too long.",
      "properties": {
        "menu": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "menu-closed",
          "type": "string"
        }
      },
      "required": [
        "t",
        "menu"
      ],
      "type": "object"
    },
    {
      "description": "The plugin asks for a file panel, which the viewer answers.",
      "properties": {
        "directories": {
          "description": "Whether it takes folders.",
          "type": "boolean"
        },
        "files": {
          "description": "The entries of that folder but hidden ones: files, folders and bundles such as `.vst3`, whatever their type.",
          "items": {
            "type": "string"
          },
          "type": "array"
        },
        "folder": {
          "description": "The name of the folder it lists, never its path; empty for a folder without one, such as `/`.",
          "type": "string"
        },
        "kind": {
          "$ref": "#/$defs/PanelKind"
        },
        "message": {
          "description": "The message it shows, which may be empty.",
          "type": "string"
        },
        "multiple": {
          "description": "Whether it takes several entries.",
          "type": "boolean"
        },
        "name": {
          "description": "The name a save panel suggests.",
          "type": "string"
        },
        "panel": {
          "description": "The panel's number, which `panel-answer` names it by.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "panel",
          "type": "string"
        },
        "types": {
          "description": "The file name extensions it takes, none for any.",
          "items": {
            "type": "string"
          },
          "type": "array"
        }
      },
      "required": [
        "t",
        "panel",
        "kind",
        "name",
        "types",
        "multiple",
        "directories",
        "message",
        "folder",
        "files"
      ],
      "type": "object"
    },
    {
      "description": "The panel returned to the plugin, answered or not.",
      "properties": {
        "panel": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "panel-finished",
          "type": "string"
        }
      },
      "required": [
        "t",
        "panel"
      ],
      "type": "object"
    },
    {
      "description": "The plugin asks to open a URL.",
      "properties": {
        "t": {
          "const": "open-url",
          "type": "string"
        },
        "url": {
          "type": "string"
        }
      },
      "required": [
        "t",
        "url"
      ],
      "type": "object"
    },
    {
      "description": "The plugin asks to show files; their names.",
      "properties": {
        "names": {
          "items": {
            "type": "string"
          },
          "type": "array"
        },
        "t": {
          "const": "reveal",
          "type": "string"
        }
      },
      "required": [
        "t",
        "names"
      ],
      "type": "object"
    },
    {
      "description": "The plugin closed the editor of the slot.",
      "properties": {
        "slot": {
          "format": "uint",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "editor-closed",
          "type": "string"
        }
      },
      "required": [
        "t",
        "slot"
      ],
      "type": "object"
    },
    {
      "description": "The session's display went away.",
      "properties": {
        "t": {
          "const": "display-lost",
          "type": "string"
        }
      },
      "required": [
        "t"
      ],
      "type": "object"
    },
    {
      "description": "The picture stopped; the session and its chain go on until closed.",
      "properties": {
        "detail": {
          "description": "Why, in English for logs.",
          "type": "string"
        },
        "t": {
          "const": "stopped",
          "type": "string"
        }
      },
      "required": [
        "t",
        "detail"
      ],
      "type": "object"
    },
    {
      "description": "The session ended; nothing follows.",
      "properties": {
        "detail": {
          "description": "The error that ended it, for a failed session.",
          "type": "string"
        },
        "reason": {
          "$ref": "#/$defs/EndReason"
        },
        "t": {
          "const": "ended",
          "type": "string"
        }
      },
      "required": [
        "t",
        "reason"
      ],
      "type": "object"
    },
    {
      "description": "Something went wrong in a session that runs on.",
      "properties": {
        "code": {
          "$ref": "#/$defs/WarningCode"
        },
        "detail": {
          "description": "What went wrong, in English for logs.",
          "type": "string"
        },
        "t": {
          "const": "warning",
          "type": "string"
        }
      },
      "required": [
        "t",
        "code",
        "detail"
      ],
      "type": "object"
    },
    {
      "description": "The answer to a viewer's `ping`, with its `c`, and how long, in milliseconds, of the idle limit is left now, as\nin `hello`.",
      "properties": {
        "c": {
          "format": "double",
          "type": "number"
        },
        "idleLeftMs": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "pong",
          "type": "string"
        }
      },
      "required": [
        "t",
        "c",
        "idleLeftMs"
      ],
      "type": "object"
    },
    {
      "description": "Sent before each video frame: its RTP timestamp, the last input it shows and how long it took to encode.",
      "properties": {
        "encodeMicros": {
          "description": "How long the frame took to encode, in microseconds.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "input": {
          "description": "The `seq` of the last input passed on to the editor when the frame was handed to the encoder.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "frame",
          "type": "string"
        },
        "ts": {
          "description": "The frame's RTP timestamp.",
          "format": "uint32",
          "minimum": 0,
          "type": "integer"
        }
      },
      "required": [
        "t",
        "ts",
        "input",
        "encodeMicros"
      ],
      "type": "object"
    },
    {
      "description": "The encoder's totals since the session started, and the seconds since then.",
      "properties": {
        "bytes": {
          "description": "Bytes encoded.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "dropped": {
          "description": "Frames the encoder refused or failed.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "encodeMicros": {
          "description": "The time spent encoding, in microseconds.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "frames": {
          "description": "Frames encoded.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "stats",
          "type": "string"
        },
        "uptime": {
          "description": "Seconds since the session started.",
          "format": "double",
          "type": "number"
        }
      },
      "required": [
        "t",
        "frames",
        "bytes",
        "dropped",
        "encodeMicros",
        "uptime"
      ],
      "type": "object"
    },
    {
      "description": "Where the preview stands.",
      "properties": {
        "bypass": {
          "description": "Whether it plays the file as if the chain were not there.",
          "type": "boolean"
        },
        "end": {
          "description": "The file's length before the tail room.",
          "format": "double",
          "type": "number"
        },
        "file": {
          "description": "The file playing, of the `files` the preview may play.",
          "format": "uint",
          "minimum": 0,
          "type": "integer"
        },
        "files": {
          "description": "How many files the preview may play.",
          "format": "uint",
          "minimum": 0,
          "type": "integer"
        },
        "id": {
          "description": "The application's ID of the file.",
          "type": "string"
        },
        "length": {
          "description": "The file's length with the tail room after it.",
          "format": "double",
          "type": "number"
        },
        "loop": {
          "description": "Whether it plays the file over and over.",
          "type": "boolean"
        },
        "playing": {
          "type": "boolean"
        },
        "position": {
          "description": "Where the preview stands.",
          "format": "double",
          "type": "number"
        },
        "t": {
          "const": "transport",
          "type": "string"
        }
      },
      "required": [
        "t",
        "file",
        "id",
        "files",
        "position",
        "length",
        "end",
        "playing",
        "loop",
        "bypass"
      ],
      "type": "object"
    }
  ],
  "title": "ToViewer"
};

/** The JSON Schema of what a viewer sends the sender. */
export const viewerMessageJsonSchema: z.core.JSONSchema.JSONSchema = {
  "$defs": {
    "PointerAction": {
      "oneOf": [
        {
          "const": "down",
          "description": "A button went down.",
          "type": "string"
        },
        {
          "const": "up",
          "description": "The button that went down came up.",
          "type": "string"
        },
        {
          "const": "move",
          "description": "The pointer moved, dragging while a button is down.",
          "type": "string"
        }
      ]
    },
    "PointerButton": {
      "oneOf": [
        {
          "const": "left",
          "description": "The primary button.",
          "type": "string"
        },
        {
          "const": "right",
          "description": "The secondary button.",
          "type": "string"
        },
        {
          "const": "middle",
          "description": "The wheel's button.",
          "type": "string"
        }
      ]
    },
    "WheelStep": {
      "oneOf": [
        {
          "const": "line",
          "description": "Lines, as a mouse wheel's notches turn.",
          "type": "string"
        },
        {
          "const": "point",
          "description": "Region points, as a trackpad scrolls.",
          "type": "string"
        }
      ]
    }
  },
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "description": "A message from the viewer: input to the shown editor, answers to its menus and panels, and the preview's controls.\nInputs carry a sequence number that the frames encoded after the sender applied it repeat back, and modifiers as\nbits: 1 Shift, 2 Control, 4 Option, 8 Command, 16 Caps Lock.",
  "oneOf": [
    {
      "description": "A button went down or up, or the pointer moved, at `x`, `y` in region points. An up releases the button held,\nand a move drags it; neither reads `button`, and a move does not read `clicks`.",
      "properties": {
        "button": {
          "$ref": "#/$defs/PointerButton"
        },
        "clicks": {
          "description": "The click count of a down or up: 2 for the second click of a double click.",
          "format": "uint32",
          "minimum": 0,
          "type": "integer"
        },
        "kind": {
          "$ref": "#/$defs/PointerAction"
        },
        "mods": {
          "format": "uint32",
          "minimum": 0,
          "type": "integer"
        },
        "seq": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "pointer",
          "type": "string"
        },
        "x": {
          "format": "double",
          "type": "number"
        },
        "y": {
          "format": "double",
          "type": "number"
        }
      },
      "required": [
        "t",
        "seq",
        "kind",
        "button",
        "x",
        "y",
        "clicks",
        "mods"
      ],
      "type": "object"
    },
    {
      "description": "The pointer moved by `dx`, `dy` points without a place, as in a drag the plugin hides the cursor for.",
      "properties": {
        "dx": {
          "format": "double",
          "type": "number"
        },
        "dy": {
          "format": "double",
          "type": "number"
        },
        "mods": {
          "format": "uint32",
          "minimum": 0,
          "type": "integer"
        },
        "seq": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "motion",
          "type": "string"
        }
      },
      "required": [
        "t",
        "seq",
        "dx",
        "dy",
        "mods"
      ],
      "type": "object"
    },
    {
      "description": "The wheel or a trackpad scrolled by `dx`, `dy` at `x`, `y`.",
      "properties": {
        "dx": {
          "format": "double",
          "type": "number"
        },
        "dy": {
          "format": "double",
          "type": "number"
        },
        "mods": {
          "format": "uint32",
          "minimum": 0,
          "type": "integer"
        },
        "seq": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "wheel",
          "type": "string"
        },
        "unit": {
          "$ref": "#/$defs/WheelStep"
        },
        "x": {
          "format": "double",
          "type": "number"
        },
        "y": {
          "format": "double",
          "type": "number"
        }
      },
      "required": [
        "t",
        "seq",
        "x",
        "y",
        "dx",
        "dy",
        "unit",
        "mods"
      ],
      "type": "object"
    },
    {
      "description": "A key went down or up.",
      "properties": {
        "bare": {
          "description": "The characters it types with Shift but no other modifier, as AppKit's `charactersIgnoringModifiers`.",
          "type": "string"
        },
        "chars": {
          "description": "The characters it types, as AppKit's `characters`.",
          "type": "string"
        },
        "code": {
          "description": "Its macOS virtual key code.",
          "format": "uint16",
          "maximum": 65535,
          "minimum": 0,
          "type": "integer"
        },
        "down": {
          "type": "boolean"
        },
        "mods": {
          "format": "uint32",
          "minimum": 0,
          "type": "integer"
        },
        "repeat": {
          "description": "Whether the key is held and repeats.",
          "type": "boolean"
        },
        "seq": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "key",
          "type": "string"
        }
      },
      "required": [
        "t",
        "seq",
        "down",
        "code",
        "chars",
        "bare",
        "repeat",
        "mods"
      ],
      "type": "object"
    },
    {
      "description": "Text typed without a key AppKit knows, or composed by an input method.",
      "properties": {
        "seq": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "text",
          "type": "string"
        },
        "text": {
          "type": "string"
        }
      },
      "required": [
        "t",
        "seq",
        "text"
      ],
      "type": "object"
    },
    {
      "description": "The modifiers held changed with no other input.",
      "properties": {
        "mods": {
          "format": "uint32",
          "minimum": 0,
          "type": "integer"
        },
        "seq": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "mods",
          "type": "string"
        }
      },
      "required": [
        "t",
        "seq",
        "mods"
      ],
      "type": "object"
    },
    {
      "description": "Releases a held button, the keys down and the modifiers, as when the viewer lost the focus.",
      "properties": {
        "t": {
          "const": "release",
          "type": "string"
        }
      },
      "required": [
        "t"
      ],
      "type": "object"
    },
    {
      "description": "Chooses the item of an open menu at `path`: an item's `index` in the menu, then one in its submenu, and so on to\nthe item chosen.",
      "properties": {
        "menu": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "path": {
          "items": {
            "format": "uint",
            "minimum": 0,
            "type": "integer"
          },
          "type": "array"
        },
        "t": {
          "const": "menu-choose",
          "type": "string"
        }
      },
      "required": [
        "t",
        "menu",
        "path"
      ],
      "type": "object"
    },
    {
      "description": "Closes an open menu without a choice.",
      "properties": {
        "menu": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "menu-close",
          "type": "string"
        }
      },
      "required": [
        "t",
        "menu"
      ],
      "type": "object"
    },
    {
      "description": "Moves a window the plugin opened, by its `id` in `windows`, so its top-left corner is at `x`, `y`: input\ncannot drag a title bar, which the window server tracks.",
      "properties": {
        "t": {
          "const": "window-move",
          "type": "string"
        },
        "window": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "x": {
          "format": "double",
          "type": "number"
        },
        "y": {
          "format": "double",
          "type": "number"
        }
      },
      "required": [
        "t",
        "window",
        "x",
        "y"
      ],
      "type": "object"
    },
    {
      "description": "Closes a window the plugin opened, by its `id` in `windows`, as its close button does.",
      "properties": {
        "t": {
          "const": "window-close",
          "type": "string"
        },
        "window": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        }
      },
      "required": [
        "t",
        "window"
      ],
      "type": "object"
    },
    {
      "description": "Names of entries in the folder the panel listed, or none to cancel.",
      "properties": {
        "names": {
          "items": {
            "type": "string"
          },
          "type": [
            "array",
            "null"
          ]
        },
        "panel": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "panel-answer",
          "type": "string"
        }
      },
      "required": [
        "t",
        "panel"
      ],
      "type": "object"
    },
    {
      "description": "Asks for a key frame, as when the browser lost a picture it needs. It and `ping` are not a person's action, which\nthe idle limit counts from.",
      "properties": {
        "t": {
          "const": "key-frame",
          "type": "string"
        }
      },
      "required": [
        "t"
      ],
      "type": "object"
    },
    {
      "description": "Asks for a `pong` with the same `c`, such as the viewer's clock, to time the round trip.",
      "properties": {
        "c": {
          "format": "double",
          "type": "number"
        },
        "t": {
          "const": "ping",
          "type": "string"
        }
      },
      "required": [
        "t",
        "c"
      ],
      "type": "object"
    },
    {
      "description": "Plays the preview from where it stands; from the file's start, after the plugins are reset.",
      "properties": {
        "t": {
          "const": "play",
          "type": "string"
        }
      },
      "required": [
        "t"
      ],
      "type": "object"
    },
    {
      "description": "Stops the preview where it stands.",
      "properties": {
        "t": {
          "const": "stop",
          "type": "string"
        }
      },
      "required": [
        "t"
      ],
      "type": "object"
    },
    {
      "description": "Moves the preview to `position` seconds into the file.",
      "properties": {
        "position": {
          "format": "double",
          "type": "number"
        },
        "t": {
          "const": "seek",
          "type": "string"
        }
      },
      "required": [
        "t",
        "position"
      ],
      "type": "object"
    },
    {
      "description": "Plays the file over and over, or once.",
      "properties": {
        "on": {
          "type": "boolean"
        },
        "t": {
          "const": "loop",
          "type": "string"
        }
      },
      "required": [
        "t",
        "on"
      ],
      "type": "object"
    },
    {
      "description": "Plays the file as if the chain were not there, or through it.",
      "properties": {
        "on": {
          "type": "boolean"
        },
        "t": {
          "const": "bypass",
          "type": "string"
        }
      },
      "required": [
        "t",
        "on"
      ],
      "type": "object"
    },
    {
      "description": "Puts the preview at the start of its file `index`, of the `files` the `transport` message counts; it plays on\nif it was playing.",
      "properties": {
        "index": {
          "format": "uint",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "file",
          "type": "string"
        }
      },
      "required": [
        "t",
        "index"
      ],
      "type": "object"
    }
  ],
  "title": "FromViewer"
};
