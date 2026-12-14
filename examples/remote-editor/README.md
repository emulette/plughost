# Remote editor example

Works real plugins' editors from a browser. A small server around
[`plughost-remote-sender`](../../crates/plughost-remote-sender) and a page that uses
[`plughost-remote-receiver`](../../packages/plughost-remote-receiver) as it is built. It shows how
an application joins the two, end to end:

- it lists the installed plugins and the test plugins that have editors;
- it opens a chain's editors on a session display and works them from the page: the plugins'
  menus, file panels and window title bars, and a transport;
- it previews the WAV files uploaded to its folder;
- it saves the chain's states there and opens a saved chain again;
- it renders the folder's files through a saved chain, offline, for download.

It is an example, not a service: it has no sign-in and no limit on uploads or downloads, and it
gives the page its management key. Do not run it where others can reach it. Over plain HTTP it
answers only to `localhost` and IP addresses, so a site that points its own name at this machine
cannot read the key. It is not published.

## Run it

On a Mac with Apple Silicon and macOS 15 or later, from the repository's root:

```sh
examples/remote-editor/run.sh
```

The script builds the plughost helper, the test plugins (which needs full Xcode, not
only its command line tools, and CMake, and downloads the VST3 SDK the first time) and the receiver package (Node.js 24), then
starts the example at <http://localhost:8480>. Arguments after the script go to the example;
`--help` lists them. Ctrl-C stops it and ends its sessions; a session no one
works for five minutes ends by itself.

The process that runs it, such as the terminal, needs two permissions in System Settings ›
Privacy & Security:

- **Screen Recording**, to capture the editors;
- **Accessibility**, to keep the Mac's own mouse and keyboard away from the editors.

Sessions show on a session display: an active display that is neither built in nor the main one,
such as an HDMI dummy plug. On a Mac without one:

- `--virtual-display` makes a virtual display while the example runs (experimental);
- `cargo run -p plughost-remote-example --bin plughost-remote-example-display` holds one until it
  is stopped. Run it once per login, and keep it running across the example's restarts: each
  virtual display made and removed leaves load in macOS's ColorSync that only a restart clears.

The first start scans the installed plugins, loading each one, and a plugin without a license may
show a window to answer. Later starts load only the plugins that are new or have changed since;
`--rescan` loads them all again, and `--no-installed` lists only the plugins in the `--plugins`
folders, the test plugins among them, and no Audio Unit.

From another machine, the page needs HTTPS, as browsers give audio worklets only to secure pages:
pass `--listen 0.0.0.0:8480 --cert cert.pem --key key.pem` with a certificate the browser trusts
and its PEM private key (as [mkcert](https://github.com/FiloSottile/mkcert) makes them). Outside one
network, give the connections a TURN server: `--turn-url` with `--turn-secret` (coturn's
`use-auth-secret`), or `--cloudflare-key-id` with `--cloudflare-token`. `--relay` has the page
connect only through TURN, to try it. `--ice-server` takes only STUN servers. Without `--cert` and
`--key` the example listens only on a loopback address.

## The folder

Everything goes in `target/remote-example`, or the folder `--folder` names:

| Path | Holds |
| --- | --- |
| `files/` | The uploaded WAV files, which the preview plays and the renders take. Plugins' save panels list this folder too, and so do their open panels that name no folder. |
| `chains/<name>/` | A saved chain: `chain.json`, the management API's answer to the confirmation, and each slot's state. |
| `renders/<name>/` | The files rendered through the chain saved as `<name>`. |
| `scan-cache.json` | The plugin scan's cache. |

A file renders with the layouts its preview uses: a mono file through a mono chain, stereo from
the slot set to turn it stereo. A plugin that takes no mono input refuses a mono file until the
chain turns stereo before it.

## How it is built

- [`src/serve.rs`](src/serve.rs) starts the sender and serves its management API and signaling
  endpoint with the example's own paths, and watches the session displays on the main thread.
- [`src/app.rs`](src/app.rs) is the application's side of the sender: where states are kept and
  what the preview plays.
- [`src/routes.rs`](src/routes.rs) serves the page and the example's paths for files, saved chains
  and renders, behind the management key.
- [`src/render.rs`](src/render.rs) renders with plughost's offline WAV rendering.
- [`page/main.js`](page/main.js) calls the management API, and draws what the receiver's session
  tells it: the picture, the plugins' windows, menus and panels, and the transport.
