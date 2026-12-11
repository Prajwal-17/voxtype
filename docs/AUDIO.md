# Audio capture and recovery

Both clients capture 16 kHz mono signed 16-bit PCM. Deepgram receives streaming
PCM; the experimental desktop [Codex subscription provider](CODEX_TRANSCRIPTION.md)
uploads a WAV after Stop. Local WAV files use the same audio format. The capture code owns route selection, buffering and recovery;
the transcription session never sees a device-specific format.

## Route policy

Desktop automatically uses the microphone of the connected headset, preferring
the device used for playback. USB and wired headset inputs take priority over the
built-in microphone, including wired jacks exposed as ports on the built-in audio
source. Unavailable jack ports and monitor/loopback sources are excluded. With no
headset input, capture uses the system microphone. The route is resolved before
every recording, so reconnecting devices needs no saved selection or refresh.

A Bluetooth headset in A2DP is switched to a microphone-capable HFP profile for
the take and its previous playback profile is restored afterward. Headphones
without a microphone and cards switched off are skipped. If activating a selected
headset fails, capture reports the failure instead of silently using the laptop.

Android prefers a USB or wired headset input and otherwise the built-in
microphone. `AudioRecord.setPreferredDevice` pins that choice, and the recorder
updates its health monitor if Android still reports a Bluetooth route.

## Bluetooth transport reliability

HFP/HSP carries a microphone over SCO. It is narrowband by design, and the
Linux/PipeWire and Android HAL paths have documented failure modes where SCO
packets are corrupted or never delivered while the source remains open. The
symptom is not a normal low-quality call recording: saved PCM can contain long
runs of exact digital zeros interleaved with short broadband bursts, so the
first seconds are clear and the rest is unusable. Deepgram receives the same
corrupt samples and cannot recover the words.

Consequently:

- Desktop call mode prefers CVSD over mSBC. mSBC is clearer but has a wider
  reported set of adapter/BlueZ interoperability failures. The quality tradeoff
  is intentional.
- After switching profiles, the desktop waits for the card's active profile and
  the new source to remain stable for 250 ms before opening `parec`. The whole
  readiness check shares one 4 s deadline, so two slow `pactl` probes cannot
  stretch into minutes.
- Bluetooth capture asks for a 160 ms latency hint instead of 40 ms, so the
  transport is not starved after its initial buffers drain.
- Capture tears down `parec` and restores the previous profile as soon as the
  audio queue drains, before remote finalization or transcript cleanup. The
  restore command's exit status is checked and retried; a failure is reported
  instead of leaving the headset silently in call mode.
- Both clients detect the zero-heavy burst pattern and end the take with a
  clear message instead of presenting a confident transcript of noise. Android
  aggregates short reads into fixed 100 ms frames so a burst of partial reads
  cannot trigger the detector early. On Android, recovery text is only promised
  when a finalized recording or partial transcript actually exists.

## Verification

Desktop tests cover automatic Bluetooth profile switching, multiple headsets,
USB and wired jack detection, disconnected-device fallback, the shared readiness
deadline, playback restoration, and the digital-burst detector. An ignored hardware
test prepares the active Bluetooth headset and restores playback without recording.
Android tests cover input policy and a burst detector that aggregates partial reads.
Neither test suite can prove a particular Bluetooth adapter works; that
requires the device and a real SCO link. A healthy capture has ordinary speech
energy and very few exact zero samples; a failing SCO capture is mostly exact
zeros with bursts.

When a Bluetooth microphone fails, reconnect it or disconnect it to use the
built-in microphone. The application cannot repair a corrupted kernel SCO
transport.
