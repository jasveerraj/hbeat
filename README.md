# hbeat

[![CI](https://github.com/jasveerraj/hbeat/actions/workflows/ci.yml/badge.svg)](https://github.com/jasveerraj/hbeat/actions/workflows/ci.yml)

A tiny floating macOS widget that shows CPU and memory usage, written in Rust.

> **Preview (v0.1.4).** It works on the author's Mac, but its automated tests cover only parts of it,
> it is not notarized by Apple, and it has had limited testing. See [Known limits](#known-limits).

<p>
  <img src="docs/card.png" width="280" alt="hbeat card showing CPU and memory usage">
  <img src="docs/expanded.png" width="280" alt="hbeat expanded view with cores, load, swap, top processes and RAM map">
</p>
<p>
  <img src="docs/pill.png" width="196" alt="hbeat compact pill">
  <img src="docs/icon.png" width="52" alt="hbeat round icon">
</p>

*Screenshots are rendered by the app's drawing code using made-up sample data.*

## What it does

- Floats above other windows and is set to follow you across Spaces and full-screen apps. No Dock icon.
- **Card:** CPU and memory percentages, 60-second graphs, memory used, the busiest process and swap.
- **See more:** per-core load, load average, swap, uptime and the top three processes by CPU.
- **RAM map:** the top four apps by memory, other apps, wired, compressed, cached and free memory.
- Near the bottom of the screen, the widget moves up while a taller view is open and returns when you close it.
- **Pill** and **icon** views for when you want it out of the way.
- **Colours:** green at low load, amber at medium, red at high.
- **Sound alerts** when CPU or memory stays very high.

- **Open at login:** off by default. The tick box appears only when hbeat runs from an installed app. Not in the v0.1.4 download yet.

Values refresh every second. The process lists refresh every three seconds.

## Controls

| Action | Result |
|---|---|
| Drag | Move the widget |
| Click the pulse symbol at the top right of the card | Shrink to the icon |
| Click the icon | Open the card |
| Double-click the card or pill | Switch between card and pill |
| Click **See more** / **See less** | Open or close the extra details |
| Click **RAM map** (in the extra details) | Open or close the RAM map |
| Tick **Open at login** (beside **RAM map**) | Start hbeat when you log in, or stop doing so |
| `m` | Mute or unmute alerts |
| `t` | Play a test alert |
| Right-click, `q` or `Esc` | Quit |

Click the widget first so that it receives key presses. The letter keys also work with Caps Lock on, and are ignored while Cmd or Ctrl is held (so Cmd+M does not mute), except Cmd/Ctrl+Q, which quits.

## Alerts

A sound plays after three one-second readings in a row above a threshold.

| Level | CPU | Memory | Repeats at most every |
|---|---|---|---|
| Warning | 90% | 92% | 30 seconds |
| Critical | 97% | 96% | 8 seconds |

To change them, add lines to the settings file (see [Safety and privacy](#safety-and-privacy)) and restart hbeat:

```
warn_cpu=80
crit_cpu=95
warn_mem=85
crit_mem=94
```

Each is a percentage from 1 to 100, and a warning level must stay below its critical level. Anything else is ignored and the default is used. hbeat keeps these lines when it saves the file.

## Requirements

- macOS. Tested only on macOS 26.3 with an Apple M1.
- The downloadable build is for Apple Silicon only.
- To build from source: a Rust toolchain (tested with Rust 1.92).

## Install

### Download

1. Download `hbeat.dmg` from the [Releases page](https://github.com/jasveerraj/hbeat/releases).
2. Open it and drag **hbeat** into **Applications**.
3. Open hbeat. macOS will block it, because the app is not notarized by Apple.
4. If you trust the app, go to **System Settings → Privacy & Security**, scroll down, and click
   **Open Anyway** next to the message about hbeat.

If macOS says the app is damaged, you can remove the download flag in Terminal. Only do this for a
file you downloaded from this repository's Releases page.

```sh
xattr -dr com.apple.quarantine /Applications/hbeat.app
```

hbeat appears near the top right of your main screen.

### Build from source

```sh
git clone https://github.com/jasveerraj/hbeat.git
cd hbeat
cargo run --release
```

To make the app and disk image in `dist/` (this deletes and recreates that folder):

```sh
./scripts/bundle.sh
```

The script also needs `python3`.

## Resource use

Measured once for v0.1.1 on an Apple M1, in card view over 60 seconds: about **33 MB** memory
footprint and **1.6%** of one CPU core. The program file is under 1 MB and the disk image is
about 1.1 MB. Your numbers will differ.

## Safety and privacy

- hbeat reads CPU and memory statistics and process names from your Mac.
- Its own code makes no network connections.
- It writes one small file, `~/Library/Application Support/hbeat/settings.txt`, holding the
  window position, mute setting, whether it was a card, pill or icon, and which sections were open. Delete it to reset them.
- If you tick **Open at login**, it also writes `~/Library/LaunchAgents/com.hbeat.widget.plist`; unticking removes it.
- It does not stop processes or change system settings.
- If hbeat ever crashes, the reason is appended to `panic.log` in the same folder (local only; nothing is sent).
- To play alerts it runs the macOS `afplay` command with a built-in system sound.

## Known limits

- Automated tests cover the colour levels, alert thresholds, text shortening, history, a drawing check and which keys do what. Window handling and clicks are not tested.
- Ad-hoc signed and not notarized.
- Intel Macs and older macOS versions are untested.
- Memory used is counted as app + wired + compressed, the categories Activity Monitor uses. Small differences are possible.
- Per-app sizes in the RAM map are estimates, scaled to fit total app memory.
- The fully expanded view is 742 points tall, so part of it is cut off on a screen shorter than that.
- Position, mute, the card, pill or icon view, and whether **See more** and the RAM map were open are remembered.
- No settings screen. If you turn hbeat off in System Settings → Login Items, the tick box still shows as ticked.

## Licence

[MIT](LICENSE). Third-party code is listed in [THIRD-PARTY.md](THIRD-PARTY.md).
