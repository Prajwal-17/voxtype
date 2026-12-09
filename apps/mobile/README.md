# VoxType Mobile

Expo and React Native app for Android dictation. Its native voice bubble inserts
text into the active field while keeping your existing keyboard.

## Setup

Follow the [workspace setup](../../README.md#quick-start) and [API setup](../api/README.md#setup).
Use Android 13+, JDK 17, and an Android SDK with `adb` on your path. Set
`ANDROID_HOME` to your SDK location and connect an emulator or USB debugging device.
Expo Go cannot run the native module.

## Development

With the local API running, build and launch from the repository root:

```sh
adb reverse tcp:8787 tcp:8787
APP_VARIANT=development pnpm exec turbo run android --filter=@voxtype/mobile
```

Installs **VoxType Dev** and starts Metro. Development uses `http://localhost:8787`;
enter any valid email address to sign in directly. `adb reverse` makes the local
API reachable from the phone without an OAuth tunnel. Set `EXPO_PUBLIC_API_URL`
to use another API; public APIs and production apps require Google OAuth.

Sign in, grant microphone permission, and enable **VoxType Dev voice bubble** in
Android accessibility settings.

## Microphone routing

Recording prefers a wired or USB headset microphone and otherwise the built-in
microphone. Bluetooth earbuds stay on their media route, so opening the
microphone does not force them into narrowband HFP/SCO call mode. If Android
still routes capture to a Bluetooth input, the recorder watches the routed
device and ends a take with a clear recovery message when the transport
degrades into digital bursts. Short `AudioRecord.read` results are aggregated
into fixed 100 ms frames, so partial reads cannot trigger the detector early.
If the take finalized audio or partial text, it remains in **Transcripts →
Local recordings**; when nothing was captured, the message says so and directs
you to Automatic or the phone microphone instead of promising a saved file.

## App compatibility

The bubble supports ordinary text fields, including chat editors that disable
personalized keyboard learning. Editors that support pasting receive dictation
through their paste action; the transcript stays on the clipboard for manual
paste if needed. Password, OTP, numeric and payment fields remain excluded.

Some payment apps, including Paytm, block payments while an accessibility service
is enabled, even with its bubble hidden. Before paying, choose **Pause for
payments** in VoxType Settings or its ready notification. This cancels any pending
bubble dictation and turns off VoxType's accessibility service. After paying, use
**Enable accessibility** in VoxType Settings to enable it again. Android requires
you to re-enable access yourself; VoxType does not bypass payment security checks.

## Build

Run [Android Development Build](../../.github/workflows/mobile-dev-build.yaml) in
GitHub Actions with your branch and HTTPS API origin. Install the APK artifact;
it includes the JavaScript bundle and runs without Metro.
