//! Stop drains capture before uploading; cancellation drops auth/HTTP futures.
use crate::{
    audio, codex,
    model::{Phase, Settings, Snapshot},
    recordings,
    session::Control,
};
use std::{
    future::Future,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

pub async fn run(
    settings: &Settings,
    snapshot: &mut Snapshot,
    control: &mut mpsc::Receiver<Control>,
    capture: &mut audio::Capture,
    publish: impl Fn(&Snapshot),
) -> Result<bool, String> {
    run_with(
        settings,
        snapshot,
        control,
        capture,
        publish,
        codex::credentials(),
        |audio, auth| codex::transcribe_authenticated(audio, &settings.language, auth),
    )
    .await
}

fn append(pcm: &mut Vec<u8>, packets: Vec<Vec<u8>>) -> Result<(), String> {
    for packet in packets {
        if pcm.len() + packet.len() + 44 > codex::MAX_AUDIO_BYTES {
            return Err("Codex transcription reached its 20 MB audio limit. Your recording is kept; select Deepgram to retry it.".into());
        }
        pcm.extend(packet);
    }
    Ok(())
}

fn stop(capture: &mut audio::Capture, snapshot: &mut Snapshot, started: Instant) {
    capture.stop();
    snapshot.phase = Phase::Finishing;
    snapshot.elapsed_ms = started.elapsed().as_millis() as u64;
    snapshot.level = 0.0;
    snapshot.speech_active = false;
}

async fn run_with<C, A, T, F>(
    settings: &Settings,
    snapshot: &mut Snapshot,
    control: &mut mpsc::Receiver<Control>,
    capture: &mut audio::Capture,
    publish: impl Fn(&Snapshot),
    authentication: A,
    transcribe: T,
) -> Result<bool, String>
where
    A: Future<Output = Result<C, String>>,
    T: FnOnce(Vec<u8>, C) -> F,
    F: Future<Output = Result<String, String>>,
{
    let started = Instant::now();
    let mut gate = audio::SpeechGate::new(settings.voice_detection);
    let mut health = audio::CaptureHealth::new();
    let mut pcm = Vec::new();
    let mut stopping = false;
    let mut audio_done = false;
    let mut auth = None;
    let mut last_audio = tokio::time::Instant::now();
    let deadline = last_audio + Duration::from_secs(600);
    tokio::pin!(authentication);
    loop {
        tokio::select! {
            biased;
            command = control.recv() => match command {
                Some(Control::Stop) if !stopping => {
                    stopping = true; stop(capture, snapshot, started); publish(snapshot);
                },
                Some(Control::Stop) => {},
                _ => return Ok(false),
            },
            result = &mut authentication, if auth.is_none() => { auth = Some(result?); },
            frame = capture.frames.recv(), if !audio_done => match frame {
                Some(Ok(bytes)) => {
                    if capture.bluetooth && !stopping && health.push(&bytes) {
                        return Err(crate::session::BLUETOOTH_UNSTABLE.into());
                    }
                    last_audio = tokio::time::Instant::now();
                    if !stopping {
                        snapshot.level = audio::level(&bytes);
                        snapshot.elapsed_ms = started.elapsed().as_millis() as u64;
                    }
                    append(&mut pcm, gate.push(bytes))?;
                    snapshot.speech_active = !stopping && gate.speaking;
                    publish(snapshot);
                },
                Some(Err(error)) => return Err(error),
                None if stopping => {
                    append(&mut pcm, gate.finish())?;
                    audio_done = true;
                    capture.shutdown(true).await;
                },
                None => return Err("The microphone stopped unexpectedly. Your recording is kept for retry.".into()),
            },
            _ = tokio::time::sleep_until(last_audio + Duration::from_secs(5)), if !audio_done =>
                return Err("No audio arrived. Check that your microphone is connected.".into()),
            _ = tokio::time::sleep_until(deadline), if !stopping => {
                stopping = true; stop(capture, snapshot, started); publish(snapshot);
            },
        }
        if audio_done && auth.is_some() {
            break;
        }
    }
    if pcm.is_empty() {
        return Ok(true);
    }
    let mut wav = recordings::wav_header(pcm.len() as u32);
    wav.extend(pcm);
    let transcription = transcribe(wav, auth.ok_or("Codex connection unavailable.")?);
    tokio::pin!(transcription);
    loop {
        tokio::select! {
            biased;
            command = control.recv() => match command {
                Some(Control::Stop) => {},
                _ => return Ok(false),
            },
            result = &mut transcription => {
                snapshot.text = result?;
                snapshot.interim.clear();
                publish(snapshot);
                return Ok(true);
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use tokio::sync::oneshot;

    fn settings() -> Settings {
        Settings {
            voice_detection: false,
            ..Settings::default()
        }
    }

    #[tokio::test]
    async fn stop_drains_the_last_samples_before_upload_and_ignores_repeated_stop() {
        let (frames, rx) = mpsc::channel(4);
        frames.send(Ok(vec![1, 2])).await.unwrap();
        frames.send(Ok(vec![3, 4])).await.unwrap();
        drop(frames);
        let mut capture = audio::Capture::simulated(rx);
        let (commands, mut control) = mpsc::channel(4);
        commands.send(Control::Stop).await.unwrap();
        commands.send(Control::Stop).await.unwrap();
        let mut snapshot = Snapshot::default();
        let completed = run_with(
            &settings(),
            &mut snapshot,
            &mut control,
            &mut capture,
            |_| {},
            async { Ok(()) },
            |wav, ()| async move {
                assert_eq!(&wav[..4], b"RIFF");
                assert_eq!(&wav[40..44], &4u32.to_le_bytes());
                assert_eq!(&wav[44..], &[1, 2, 3, 4]);
                Ok("Finished transcript".into())
            },
        )
        .await
        .unwrap();
        assert!(completed);
        assert_eq!(snapshot.text, "Finished transcript");
        assert!(snapshot.phase == Phase::Finishing);
        assert_eq!(snapshot.level, 0.0);
    }

    #[tokio::test]
    async fn cancellation_during_auth_drops_the_pending_connection_without_upload() {
        let (_frames, rx) = mpsc::channel(4);
        let mut capture = audio::Capture::simulated(rx);
        let (commands, mut control) = mpsc::channel(4);
        commands.send(Control::Cancel).await.unwrap();
        let called = Cell::new(false);
        let mut snapshot = Snapshot::default();
        let result = run_with(
            &settings(),
            &mut snapshot,
            &mut control,
            &mut capture,
            |_| {},
            std::future::pending::<Result<(), String>>(),
            |_, ()| {
                called.set(true);
                async { Ok("Must never appear".into()) }
            },
        )
        .await
        .unwrap();
        assert!(!result);
        assert!(!called.get());
        assert!(snapshot.text.is_empty());
    }

    #[tokio::test]
    async fn cancellation_during_http_never_publishes_a_transcript() {
        let (frames, rx) = mpsc::channel(4);
        frames.send(Ok(vec![1, 2])).await.unwrap();
        drop(frames);
        let mut capture = audio::Capture::simulated(rx);
        let (commands, mut control) = mpsc::channel(4);
        commands.send(Control::Stop).await.unwrap();
        let (upload_started, wait_upload) = oneshot::channel();
        let mut snapshot = Snapshot::default();
        let preferences = settings();
        let run = run_with(
            &preferences,
            &mut snapshot,
            &mut control,
            &mut capture,
            |_| {},
            async { Ok(()) },
            |_, ()| async {
                upload_started.send(()).unwrap();
                std::future::pending::<Result<String, String>>().await
            },
        );
        let cancel = async {
            wait_upload.await.unwrap();
            commands.send(Control::Cancel).await.unwrap();
        };
        let (result, ()) = tokio::join!(run, cancel);
        assert!(!result.unwrap());
        assert!(snapshot.text.is_empty());
    }

    #[tokio::test]
    async fn provider_errors_and_capture_errors_never_complete_or_publish_text() {
        for capture_error in [false, true] {
            let (frames, rx) = mpsc::channel(4);
            frames
                .send(if capture_error {
                    Err("Capture failed".into())
                } else {
                    Ok(vec![1, 2])
                })
                .await
                .unwrap();
            drop(frames);
            let mut capture = audio::Capture::simulated(rx);
            let (commands, mut control) = mpsc::channel(4);
            commands.send(Control::Stop).await.unwrap();
            let mut snapshot = Snapshot::default();
            let result = run_with(
                &settings(),
                &mut snapshot,
                &mut control,
                &mut capture,
                |_| {},
                async { Ok(()) },
                |_, ()| async { Err("Account unavailable".into()) },
            )
            .await;
            assert!(result.is_err());
            assert!(snapshot.text.is_empty());
        }
    }

    #[tokio::test]
    async fn no_audio_skips_upload_and_empty_transcript_is_a_successful_empty_take() {
        for has_audio in [false, true] {
            let (frames, rx) = mpsc::channel(4);
            if has_audio {
                frames.send(Ok(vec![1, 2])).await.unwrap();
            }
            drop(frames);
            let mut capture = audio::Capture::simulated(rx);
            let (commands, mut control) = mpsc::channel(4);
            commands.send(Control::Stop).await.unwrap();
            let mut snapshot = Snapshot::default();
            let called = Cell::new(false);
            let result = run_with(
                &settings(),
                &mut snapshot,
                &mut control,
                &mut capture,
                |_| {},
                async { Ok(()) },
                |_, ()| {
                    called.set(true);
                    async { Ok(String::new()) }
                },
            )
            .await
            .unwrap();
            assert!(result);
            assert_eq!(called.get(), has_audio);
            assert!(snapshot.text.is_empty());
        }
    }

    #[tokio::test]
    async fn authentication_failure_and_unexpected_eof_never_upload() {
        for auth_failure in [false, true] {
            let (frames, rx) = mpsc::channel(4);
            frames.send(Ok(vec![1, 2])).await.unwrap();
            drop(frames);
            let mut capture = audio::Capture::simulated(rx);
            let (_commands, mut control) = mpsc::channel(4);
            let mut snapshot = Snapshot::default();
            let uploaded = Cell::new(false);
            let result = run_with(
                &settings(),
                &mut snapshot,
                &mut control,
                &mut capture,
                |_| {},
                async {
                    if auth_failure {
                        Err("Session expired".into())
                    } else {
                        Ok(())
                    }
                },
                |_, ()| {
                    uploaded.set(true);
                    async { Ok("Must not be published".into()) }
                },
            )
            .await;
            assert!(result.is_err());
            assert!(!uploaded.get());
            assert!(snapshot.text.is_empty());
        }
    }

    #[tokio::test]
    async fn cancel_wins_when_the_transcript_is_already_ready() {
        let (frames, rx) = mpsc::channel(4);
        frames.send(Ok(vec![1, 2])).await.unwrap();
        drop(frames);
        let mut capture = audio::Capture::simulated(rx);
        let (commands, mut control) = mpsc::channel(4);
        commands.send(Control::Stop).await.unwrap();
        let mut snapshot = Snapshot::default();
        let result = run_with(
            &settings(),
            &mut snapshot,
            &mut control,
            &mut capture,
            |_| {},
            async { Ok(()) },
            |_, ()| {
                commands.try_send(Control::Cancel).unwrap();
                std::future::ready(Ok("Must not be published".into()))
            },
        )
        .await
        .unwrap();
        assert!(!result);
        assert!(snapshot.text.is_empty());
    }

    #[test]
    fn audio_buffer_is_bounded() {
        let mut pcm = vec![0; codex::MAX_AUDIO_BYTES - 44];
        assert!(append(&mut pcm, vec![vec![1, 2]]).is_err());
    }
}
