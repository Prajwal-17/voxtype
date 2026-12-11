# Codex subscription transcription (desktop, experimental)

In **Settings → Voice → Transcription provider**, choose **Deepgram** or
**Codex subscription (experimental)** and save. Existing installations default
to Deepgram. Provider choice is local to the desktop and does not change Android,
which continues to use Deepgram.

## Connect your subscription

1. Install Codex CLI on this desktop. VoxType searches the desktop process's
   `PATH`, `~/.local/bin/codex`, `/usr/local/bin/codex`, and `/usr/bin/codex`.
2. Run `codex login` in a terminal and sign in with your ChatGPT subscription.
   API-key sessions are rejected; VoxType does not use a separately billed OpenAI
   API key for this provider.
3. Select Codex in Voice settings and use **Check connection**. The status shows **Connected** or **Not connected**; hover over it for connection
   details. A connected session confirms authentication, not transcription entitlement. Dictation
   checks actual service access.

VoxType inherits `CODEX_HOME` if set. The desktop process must see the same Codex
installation, environment, and session as your terminal. After changing those,
restart VoxType. The microphone test checks capture only and does not contact
either transcription provider.

## How it works

VoxType starts `codex app-server --stdio`, initializes it, then calls
`getAuthStatus` with `includeToken: true` and `refreshToken: true`. Codex owns login,
credential storage and renewal. VoxType accepts only a ChatGPT session with a
ChatGPT account ID, holds its access token in Rust process memory, and terminates
the app-server after the request. Authentication has a 30-second deadline;
cancellation kills the child. No coding thread or conversational turn is started.
The current protocol was checked against Codex CLI 0.177.0.

The app-server realtime interface in that version exposes a conversational
thread session, without a verified standalone transcription/finalization contract.
For dictation, VoxType instead uses the concrete request pattern demonstrated by
[GPT Voice](https://github.com/entropyconquers/gpt-voice/blob/main/docs/ARCHITECTURE.md):
a multipart WAV upload directly from desktop Rust to
`https://chatgpt.com/backend-api/transcribe`. This is a private, undocumented
endpoint. Availability depends on the account and may change independently of
Codex CLI or VoxType; a Pro subscription does not guarantee this route's access.

Stop drains queued audio, releases capture and restores Bluetooth playback before
upload. Unlike Deepgram streaming, Codex produces text after Stop. Both providers
use 16 kHz mono signed 16-bit PCM; optional local pause filtering applies to new
recordings. Codex recordings stop automatically at ten minutes, with a separate
upload limit under 20 MB. Language is a hint (`en-US`/`en-GB` become `en`;
Multilingual omits the hint). Dictionary hints currently apply to Deepgram only.

After successful finalization, text follows the existing optional cleanup,
history, clipboard and paste behavior. Cleanup remains the separate VoxType
service selected by **Clean up wording**. Existing transcript sync behavior also
continues. Subscription credentials go only to local Codex and ChatGPT, never to
VoxType's API, frontend, history, diagnostics, or logs. Audio for this provider goes
directly to ChatGPT; the local WAV remains subject to the existing ten-recording
retention policy. HTTP redirects are disabled.

## Recovery

- Cancel during authentication, capture or upload discards the take and prevents
  paste. No transcription is published until the service returns a valid result.
- Empty speech produces the existing no-speech result and no automatic paste.
- A 401 refreshes through Codex once, then retries once. If still rejected, run
  `codex login` and retry the saved recording.
- Account access denied, service changes, size limits, rate limits and network
  errors produce actionable errors. VoxType never silently switches providers.
- To retry, select and save a provider in Settings, then **Regenerate** the saved
  recording in History. Retry always uses the current provider, keeps the audio,
  and replaces text only on success with nonempty speech. Files under the existing
  64 MB recovery limit can still exceed Codex's 20 MB limit; select Deepgram for
  those. Retry does not paste into another app.

A different transcription provider cannot repair damaged Bluetooth source audio.
See [audio capture and recovery](AUDIO.md).

## Validation

Rust tests use simulated capture and localhost HTTP with dummy credentials. They
cover queued audio on Stop, repeated Stop, cancellation during authentication and
upload, capture/provider failures, empty speech, bounded audio, multipart fields,
language hints, one-time auth renewal, rejected accounts, rate limits, redirects,
invalid responses and settings migration. No unit test reads local credentials,
records a microphone, or calls the live service.

An opt-in live test uses a caller-supplied synthetic WAV and the local subscription:

```sh
ffmpeg -f lavfi \
  -i 'flite=text=This is a test sentence for voice transcription.:voice=slt' \
  -ar 16000 -ac 1 -c:a pcm_s16le /tmp/voxtype-codex-test.wav
VOXTYPE_CODEX_TEST_WAV=/tmp/voxtype-codex-test.wav \
  cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml \
  codex::tests::live_subscription_fixture -- --ignored
```

On December 11, 2026, this opt-in test passed on this machine using Codex CLI
0.177.0 and a generated Flite speech WAV. The test exercised app-server
authentication and the live ChatGPT transcription endpoint, with no microphone
capture. Microphone hardware, automatic paste and long-recording quality were
not tested in that run.

Run it explicitly to check current account/network entitlement. Passing mocked
transport tests cannot establish live endpoint access or microphone/paste quality.
