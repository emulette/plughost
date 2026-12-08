// Written by scripts/generate-wire.mjs from schema/*.json. Do not edit.

import type { z } from "zod";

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
          "type": "boolean"
        },
        "index": {
          "format": "uint",
          "minimum": 0,
          "type": "integer"
        },
        "separator": {
          "type": "boolean"
        },
        "state": {
          "$ref": "#/$defs/MenuItemState"
        },
        "submenu": {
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
      "enum": [
        "off",
        "on",
        "mixed"
      ],
      "type": "string"
    },
    "PanelKind": {
      "enum": [
        "open",
        "save"
      ],
      "type": "string"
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
        "h": {
          "format": "double",
          "type": "number"
        },
        "id": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "kind": {
          "$ref": "#/$defs/WindowKind"
        },
        "outside": {
          "description": "The window lies outside the session's region.",
          "type": "boolean"
        },
        "w": {
          "format": "double",
          "type": "number"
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
        "id",
        "kind",
        "x",
        "y",
        "w",
        "h",
        "outside"
      ],
      "type": "object"
    },
    "WindowKind": {
      "enum": [
        "editor",
        "menu",
        "dialog",
        "popup",
        "other"
      ],
      "type": "string"
    }
  },
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "description": "A message to a viewer.",
  "oneOf": [
    {
      "description": "What a joining viewer gets first: the session, its chain, its region, how many encoded pixels a region point\ntakes, and how long the session lives without anything a person did.",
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
          "description": "The shown editor.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "height": {
          "format": "double",
          "type": "number"
        },
        "idleLimitMs": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "plugins": {
          "description": "Each slot's plugin title, in slot order.",
          "items": {
            "type": "string"
          },
          "type": "array"
        },
        "scale": {
          "description": "Encoded pixels per region point.",
          "format": "double",
          "type": "number"
        },
        "session": {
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
          "format": "double",
          "type": "number"
        }
      },
      "required": [
        "t",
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
        "idleLimitMs"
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
          "description": "The shown editor.",
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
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
          "items": {
            "$ref": "#/$defs/MenuItem"
          },
          "type": "array"
        },
        "menu": {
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
          "description": "The panel picks folders rather than files.",
          "type": "boolean"
        },
        "directory": {
          "type": "string"
        },
        "files": {
          "items": {
            "type": "string"
          },
          "type": "array"
        },
        "kind": {
          "$ref": "#/$defs/PanelKind"
        },
        "message": {
          "type": "string"
        },
        "multiple": {
          "type": "boolean"
        },
        "name": {
          "description": "The name a save panel suggests.",
          "type": "string"
        },
        "panel": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "panel",
          "type": "string"
        },
        "types": {
          "description": "The file types it takes.",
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
        "directory",
        "files"
      ],
      "type": "object"
    },
    {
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
      "description": "The answer to a viewer's `ping`, with its `c`.",
      "properties": {
        "c": {
          "format": "double",
          "type": "number"
        },
        "t": {
          "const": "pong",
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
      "description": "Sent before each video frame: its RTP timestamp, the last input it shows and how long it took to encode.",
      "properties": {
        "encodeMicros": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "input": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "frame",
          "type": "string"
        },
        "ts": {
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
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "dropped": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "encodeMicros": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "frames": {
          "format": "uint64",
          "minimum": 0,
          "type": "integer"
        },
        "t": {
          "const": "stats",
          "type": "string"
        },
        "uptime": {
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
          "type": "boolean"
        },
        "playing": {
          "type": "boolean"
        },
        "position": {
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
      "enum": [
        "down",
        "up",
        "move"
      ],
      "type": "string"
    },
    "PointerButton": {
      "enum": [
        "left",
        "right",
        "middle"
      ],
      "type": "string"
    },
    "WheelStep": {
      "enum": [
        "line",
        "point"
      ],
      "type": "string"
    }
  },
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "description": "A message from the viewer: input to the shown editor, answers to its menus and panels, and the preview's controls.\nInputs carry a sequence number that the frames encoded after the sender applied it repeat back.",
  "oneOf": [
    {
      "properties": {
        "button": {
          "$ref": "#/$defs/PointerButton"
        },
        "clicks": {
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
      "properties": {
        "bare": {
          "type": "string"
        },
        "chars": {
          "type": "string"
        },
        "code": {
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
      "description": "Moves a window the plug-in opened, by its `id` in `windows`, so its top-left corner is at `x`, `y`: input\ncannot drag a title bar, which the window server tracks.",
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
      "description": "Closes a window the plug-in opened, by its `id` in `windows`, as its close button does.",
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
      "description": "Plays the preview from where it stands; from the file's start, after the plug-ins are reset.",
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
      "description": "Plays the target's file `index` from its start.",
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
