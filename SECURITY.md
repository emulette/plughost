# Security policy

## Supported versions

Only the latest published release receives security fixes. Fixes ship in a new release of every
affected crate; the application and its helper must both be updated, as their versions must match.

## Reporting a vulnerability

Do not report vulnerabilities in public issues, pull requests or discussions.

Report them privately through
[GitHub private vulnerability reporting](https://github.com/emulette/plughost/security/advisories/new),
or by email to emu@muzium.kr. Include:

- the affected crate and version, OS and architecture;
- what an attacker controls and what they gain;
- a minimal reproduction, such as a file, bundle or program, and the output or crash you see.

The maintainer aims to acknowledge a report within 7 days and keeps you informed as it is
investigated and fixed. Once a fix is released, the vulnerability is published as a GitHub
security advisory, and submitted to the RustSec advisory database where it applies, crediting you
unless you prefer otherwise. Please keep the report private until then.

## Scope

plughost isolates plugins in helper processes to contain crashes and hangs. **This is not a
sandbox.** Loading a plugin runs its native code with the application's privileges; a plugin can do
anything the user running the application can do. Load only plugins you trust.

In scope:

- Unsoundness reachable from a safe public API.
- Memory corruption, code execution or unbounded resource use in the application process caused by
  data plughost parses: bundle metadata and binary headers read during discovery, the scan cache,
  `.vstpreset` and Audio Unit state data, the `plughost` command's input files, and the messages
  and shared memory a helper writes.
- The release workflow or the published crates, such as a way to publish code that is not in the
  tagged revision.

Out of scope:

- Anything a loaded plugin does with the privileges it runs with.
- `plughost-formats`, which loads plugin code into the calling process; its loaders are
  `unsafe fn` for that reason.
- Bugs in third-party plugins or plugin SDKs. Report them to their vendors.
- Vulnerabilities in dependencies with no plughost-specific impact. Report them upstream or to
  RustSec.
