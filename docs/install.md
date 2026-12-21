# Installing Fono

Fono is a single binary that links only four glibc libraries: about
24 MiB for x86_64, or about 59 MiB for the GPU-accelerated (Vulkan)
version. macOS (Apple Silicon, about 17 MB) and Windows (about 72 MB)
builds also ship, both experimental — see the Platforms section below.

There are three ways to install:
 - the one-liner script
 - the distro packages attached to releases
 - manual download + `sudo fono install`.

## One-liner (recommended)

```sh
curl -fsSL https://fono.page/install | sh
```

The script (published at <https://fono.page/install>; read it before
piping it to `sh` if you like) detects your OS and CPU and probes for
Vulkan, downloads the matching prebuilt binary into a temp dir, then runs
`fono install` — on Linux `sudo fono install` in auto-detect mode. The self-installer places the binary on
`$PATH`, writes the desktop entry / autostart hook / systemd unit (as
appropriate for the host), starts the daemon, and opens the `fono setup`
wizard in the same terminal.

Useful environment knobs:

| Variable | Effect |
|---|---|
| `FONO_VERSION=vX.Y.Z` | pin to a specific release tag |
| `FONO_VARIANT=cpu\|gpu` | override variant detection |
| `FONO_MODE=desktop\|server` | override mode detection |
| `FONO_INSTALL_NO_START=1` | skip the post-install daemon launch |
| `BIN_DIR=/path` | legacy: bypass `fono install` and drop the binary in `BIN_DIR` |

## Manual install

Download the archive that matches your CPU + GPU + libc from the
[latest release](https://github.com/bogdanr/fono/releases/latest), extract
it, and run:

```sh
sudo ./fono install
```

`sudo fono install` (with no flags) auto-detects whether the host has a
graphical session and picks the right lane:

- A visible X11 or Wayland session, an active `loginctl Type=x11/wayland`
  session, a known display-manager unit, or a writable `/tmp/.X11-unix`
  socket triggers the **desktop** lane.
- An empty graphical surface and `systemctl get-default` returning
  `multi-user.target` (or no systemd at all) triggers the **server**
  lane with a one-line banner naming the trigger.
- Anything ambiguous defaults to desktop.

Force a lane explicitly when needed:

```sh
sudo fono install --desktop      # binary + menu entry + autostart + icon + completions
sudo fono install --server       # binary + systemd unit running as user `fono` + completions
sudo fono install --dry-run      # print the planned actions, write nothing
```

## Server mode (Wyoming STT, TTS, and wake-word host)

`sudo fono install --server` is the way to run Fono headless as a LAN
voice server: it serves Wyoming speech-to-text, text-to-speech, and
wake-word detection that Home Assistant, Rhasspy, or other Fono clients
can auto-discover via mDNS.

> Running Home Assistant? The Home Assistant app or the prebuilt
> multi-arch Docker image is usually simpler; see
> [home-assistant.md](home-assistant.md).

The installer seeds `/etc/fono/config.toml` (only when no config exists
yet) with the Wyoming listener already enabled on `0.0.0.0:10300`:

```toml
[server.wyoming]
enabled = true
bind = "0.0.0.0"
port = 10300
```

It also picks the local Whisper model that suits the host's CPU and
memory and writes it as `[stt.local].model`. It chowns the file
`root:fono 0640`, starts the systemd unit, and post-start probes
`127.0.0.1:10300` over TCP to confirm the listener actually bound. The
install summary prints the bound address and how to restrict it.

**Security.** Wyoming v1 has no in-band authentication. Binding to
`0.0.0.0` exposes inference to every host that can route to TCP/10300.
Restrict exposure by:

- changing `bind` to `"127.0.0.1"` for loopback-only,
- changing `bind` to a specific NIC address (e.g. `"192.168.1.5"`),
- or blocking port 10300 at your firewall (iptables / nftables / ufw /
  firewalld).

`[server.wyoming].auth_token_ref` makes remote peers present a token.
Other Fono daemons can send one; Home Assistant cannot, so leave it empty
when Home Assistant runs on another host.

After any edit: `sudo systemctl restart fono.service`.

Re-running `sudo fono install --server` is idempotent — an existing
`/etc/fono/config.toml` is preserved byte-for-byte.

With the default `[stt].backend = "local"`, the daemon downloads that
Whisper model into `/var/cache/fono/` in the background at first start;
the listener answers straight away, and until the model arrives a
request that needs it fails with "still downloading, try again in a
minute". To use another model, set `[stt.local].model` (e.g. `"small"`,
182 MB, or `"large-v3-turbo"`, 834 MB) in `/etc/fono/config.toml` and
restart the service. Text-to-speech is served once `[tts].backend` is
set, e.g. `backend = "local"` for the on-device voice.

## Distro packages

`.deb`, `.pkg.tar.zst`, and `.txz` files are built by CI and attached to
each [release](https://github.com/bogdanr/fono/releases/latest). They
are **not regularly tested** — they may work; please file an issue if
they don't.

## Updating

```sh
fono update                 # check for a newer release, prompt, replace in place
fono update --check         # only check; exits 0 if up-to-date, 1 if not
fono update --channel prerelease    # follow pre-releases
```

The daemon also checks automatically in the background when
`[update].auto_check` is enabled (the default). `fono update`
re-execs into the new binary after replacing it, so no manual restart
is needed.

## Uninstalling

```sh
sudo fono uninstall           # reverse a previous `fono install`
sudo fono uninstall --dry-run # preview only
```

Removes every system path the installer wrote (binary, desktop entries,
icon, systemd unit, completions). In desktop mode it also wipes
`~/.cache/fono` (model weights and downloaded archives — fully
reproducible on next `fono setup`). In server mode it wipes
`/var/cache/fono`.

User data under `~/.config/fono`, `~/.local/share/fono`, and
`~/.local/state/fono` is **never touched** — remove those by hand if
you want a clean slate. See [privacy.md](privacy.md) for the full data
inventory.

## Platforms

- **Linux x86_64 and aarch64** — first-class. Daily-driven by the
  maintainer on NimbleX / Slackware; CI also covers Ubuntu and Arch.
- **macOS (Apple Silicon)** — experimental (shipped in v0.15.0). Built
  and verified on a headless remote Mac, not yet eyeballed on a physical
  display. To install: each release attaches a Metal-accelerated
  `fono-vX.Y.Z-aarch64-apple-darwin` binary — download it, `chmod +x`,
  and run `fono install`. It sets up start-at-login and walks you
  through the one-time permission grants. See
  [docs/build-macos.md](build-macos.md).
- **Windows x86_64** — experimental (shipped in v0.16.0). An early port,
  built and exercised remotely rather than daily-driven; expect rough
  edges and please file an issue. To install: each release attaches a
  `fono-vX.Y.Z-x86_64.exe` — download it and open it. It copies itself
  into `%LOCALAPPDATA%\fono`, adds a Start menu entry and an uninstaller
  in Settings > Apps, starts at sign-in and starts from there; no
  administrator prompt, and no Visual C++ Redistributable needed.
  `fono install` from a terminal does the same. Opening a newer download
  later replaces the installed copy. One download uses your GPU when a
  driver is present and falls back to the processor otherwise. See
  [docs/build-windows.md](build-windows.md).

## Verification

After install, `fono doctor` prints a diagnostic report covering config,
paths, providers, audio device, injector, overlay backend, hotkey
backend, and tray host. If something looks off, paste the output into
a [troubleshooting recipe](troubleshooting.md) or a GitHub issue.
