// Packs the package as npm publishes it and uses it from a clean project: the files it ships, its
// imports in Node, its schemas and its types.
import { execFileSync, execSync } from "node:child_process";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { SCRIPT_ERROR_MESSAGES } from "./scripts.errors.mjs";

const root = new URL("../", import.meta.url);
const output = new URL("target/package-consumer/", root);
const consumer = new URL("consumer/", output);
const shipped = [
  "LICENSE-APACHE",
  "LICENSE-MIT",
  "README.md",
  "dist/index.d.ts",
  "dist/index.js",
  "dist/preview-player.worklet.js",
  "package.json",
  "schema/remote-management.json",
  "schema/remote-viewer.json",
];

function options(directory) {
  return {
    cwd: fileURLToPath(directory),
    encoding: "utf8",
    stdio: ["ignore", "pipe", "inherit"],
  };
}

function run(args, directory) {
  return execFileSync(process.execPath, args, options(directory));
}

// Through the shell, as npm is a batch file on Windows, which only a shell starts.
function npm(command, directory) {
  return execSync(`npm ${command}`, options(directory));
}

rmSync(output, { recursive: true, force: true });
mkdirSync(consumer, { recursive: true });

const [packed] = JSON.parse(npm("pack --json --pack-destination target/package-consumer", root));
const files = packed.files.map((file) => file.path);
for (const file of shipped) {
  if (!files.includes(file)) throw new Error(SCRIPT_ERROR_MESSAGES.fileNotShipped(file));
}
const stray = files.filter((file) => /^(src|test|scripts)\//.test(file));
if (stray.length > 0) throw new Error(SCRIPT_ERROR_MESSAGES.strayFiles(stray));

writeFileSync(
  new URL("package.json", consumer),
  JSON.stringify({
    name: "receiver-consumer",
    private: true,
    type: "module",
    dependencies: {
      "plughost-remote-receiver": `file:../${packed.filename}`,
    },
  }),
);
npm("install --no-audit --no-fund --ignore-scripts", consumer);

writeFileSync(
  new URL("tsconfig.json", consumer),
  JSON.stringify({
    compilerOptions: {
      target: "ES2022",
      lib: ["dom", "es2022"],
      module: "nodenext",
      strict: true,
      noEmit: true,
      skipLibCheck: false,
    },
    include: ["types.ts"],
  }),
);
writeFileSync(
  new URL("types.ts", consumer),
  `import {
  createRemoteSession,
  PROTOCOL_VERSION,
  type RemoteJoin,
  type RemoteState,
  type ServerMessage,
} from "plughost-remote-receiver";

const join: RemoteJoin = {
  signalingUrl: "https://example.com/remote/rtc",
  token: "token",
  iceServers: [],
};
const protocol: number = PROTOCOL_VERSION;
const told = (message: ServerMessage): string => message.t;
const shown = (state: RemoteState): boolean => state.otherProtocol === null;
export { createRemoteSession, join, protocol, told, shown };
`,
);
run(
  [fileURLToPath(new URL("node_modules/typescript/bin/tsc", root)), "-p", "tsconfig.json"],
  consumer,
);

writeFileSync(
  new URL("run.mjs", consumer),
  `import { parseServerText } from "plughost-remote-receiver";
import "plughost-remote-receiver/schema/remote-viewer.json" with { type: "json" };
import "plughost-remote-receiver/schema/remote-management.json" with { type: "json" };

parseServerText(JSON.stringify({ t: "region", width: 1300, height: 800 }));
`,
);
run(["run.mjs"], consumer);
process.stdout.write(`${packed.filename} works from a clean project\n`);
