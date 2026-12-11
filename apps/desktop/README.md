# VoxType Desktop

Linux dictation app built with Tauri, React, and Rust. Records from a global shortcut
and pastes the transcript into the focused app.

## Setup

Follow the [workspace setup](../../README.md#quick-start) and [API setup](../api/README.md#setup).
Install Rust stable and these Linux build dependencies: `build-essential`, `pkg-config`,
`libwebkit2gtk-4.1-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `libssl-dev`,
`libdbus-1-dev`, and `patchelf`.

Microphone access uses `pulseaudio-utils`; account storage needs `gnome-keyring`.
Automatic paste uses `xdotool` on X11 or `ydotool` with a running `ydotoold` and
access to `/dev/uinput` on Wayland.

## Transcription providers

Deepgram remains the default. Desktop also offers **Codex subscription
(experimental)** in Settings → Voice, using your local Codex CLI ChatGPT session.
Run `codex login`, check the connection in Settings, select the provider and save.
Codex transcribes after Stop through a private ChatGPT endpoint with account-dependent
access. Android continues to use Deepgram. See [setup, behavior and recovery](../../docs/CODEX_TRANSCRIPTION.md).

## Microphone routing

VoxType automatically uses a connected headset microphone and falls back to the
built-in microphone when no external input is available. It checks connected
inputs and jack availability before every recording; no microphone selection is
required. When multiple inputs exist, the headset used for playback takes priority,
then the default external input and other connected headset microphones.

Bluetooth headsets in playback-only A2DP mode are switched to HFP for capture,
then their previous playback profile is restored as soon as capture drains.
VoxType keeps the compatible CVSD codec preference, waits for the transport to
settle, and monitors capture for corrupt audio. A failed headset activation is
reported instead of silently recording from the laptop. See
[audio capture and recovery](../../docs/AUDIO.md).

## Development

With the local API running, start from the repository root:

```sh
pnpm exec turbo run dev --filter=@voxtype/desktop
```

Starts **VoxType Dev** with separate settings and sign-in, using `http://localhost:8787`.
Enter any valid email address to sign in directly. Production builds require
Google OAuth. The default shortcut is `Ctrl Shift Space`.

The production shortcut defaults to `Right Alt`. When signed out, it shows a
“Sign in to dictate” overlay instead of opening the microphone. Its sign-in button
opens the main app and dismisses the overlay.

## Build

```sh
VOXTYPE_API_URL=https://api.example.com pnpm exec turbo run build:desktop --filter=@voxtype/desktop
```

Use your production HTTPS API URL. Output: `apps/desktop/src-tauri/target/release/bundle/deb/`.
