//! Local Codex authentication and experimental ChatGPT dictation transport.
//! Tokens never cross Tauri IPC, enter VoxType's API, or appear in error messages.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Serialize;
use serde_json::{json, Value};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout, Command},
    sync::Mutex,
};

const ENDPOINT: &str = "https://chatgpt.com/backend-api/transcribe";
pub const MAX_AUDIO_BYTES: usize = 19_999_999;
const SIGN_IN: &str = "Sign in to Codex with your ChatGPT subscription: run `codex login` in a terminal, then check the connection again. API keys are not supported.";
static AUTH_LOCK: Mutex<()> = Mutex::const_new(());

// Intentionally no Debug or Serialize implementation.
pub struct Credentials {
    token: String,
    account: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionStatus {
    cli_available: bool,
    connected: bool,
    message: String,
}

fn executable() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let mut paths: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| {
            std::env::split_paths(&path)
                .map(|p| p.join("codex"))
                .collect()
        })
        .unwrap_or_default();
    if let Some(home) = std::env::var_os("HOME") {
        paths.push(PathBuf::from(home).join(".local/bin/codex"));
    }
    paths.extend(["/usr/local/bin/codex".into(), "/usr/bin/codex".into()]);
    paths.into_iter().find(|path| {
        path.is_absolute()
            && path
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

#[tauri::command]
pub async fn codex_connection() -> ConnectionStatus {
    if executable().is_none() {
        return ConnectionStatus {
            cli_available: false,
            connected: false,
            message: "Install Codex CLI on this desktop, then run `codex login` with your ChatGPT account.".into(),
        };
    }
    match credentials().await {
        Ok(_) => ConnectionStatus {
            cli_available: true,
            connected: true,
            message: "ChatGPT session connected through local Codex. Transcription access will be checked when you transcribe.".into(),
        },
        Err(message) => ConnectionStatus { cli_available: true, connected: false, message },
    }
}

async fn send(input: &mut ChildStdin, value: Value) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(&value).map_err(|_| "Could not contact Codex.")?;
    bytes.push(b'\n');
    input
        .write_all(&bytes)
        .await
        .map_err(|_| "Could not contact Codex.".into())
}

// Bound even a malformed/unsupported CLI's output. Never surface raw RPC errors:
// they may contain session information.
async fn response(output: &mut BufReader<ChildStdout>, id: u64) -> Result<Value, String> {
    loop {
        let mut line = Vec::new();
        let n = output
            .take(262_145)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| "Could not read the Codex connection.")?;
        if n == 0 || n > 262_144 || line.last() != Some(&b'\n') {
            return Err(
                "Codex returned an invalid connection response. Update Codex CLI and try again."
                    .into(),
            );
        }
        let value: Value = serde_json::from_slice(&line)
            .map_err(|_| "Codex returned an invalid connection response.")?;
        if value["id"] != id {
            continue;
        }
        if value.get("error").is_some() {
            return Err(
                "Codex could not refresh your ChatGPT session. Run `codex login` and try again."
                    .into(),
            );
        }
        return Ok(value["result"].clone());
    }
}

fn decode_credentials(result: &Value) -> Result<Credentials, String> {
    if result["authMethod"] != "chatgpt" {
        return Err(SIGN_IN.into());
    }
    let token = result["authToken"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 65_536)
        .ok_or(SIGN_IN)?;
    let payload = token
        .split('.')
        .nth(1)
        .and_then(|p| URL_SAFE_NO_PAD.decode(p.trim_end_matches('=')).ok())
        .and_then(|p| serde_json::from_slice::<Value>(&p).ok())
        .ok_or(SIGN_IN)?;
    let account = payload["https://api.openai.com/auth"]["chatgpt_account_id"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 1024)
        .ok_or(SIGN_IN)?;
    if payload["exp"]
        .as_u64()
        .is_some_and(|exp| exp <= crate::model::now_ms() / 1000 + 30)
    {
        return Err("Your Codex session has expired. Run `codex login`, then try again.".into());
    }
    Ok(Credentials {
        token: token.into(),
        account: account.into(),
    })
}

pub async fn credentials() -> Result<Credentials, String> {
    tokio::time::timeout(Duration::from_secs(30), async {
        let _auth = AUTH_LOCK.lock().await;
        let executable = executable().ok_or("Codex CLI was not found. Install it on this desktop and run `codex login`.")?;
        let mut command = Command::new(executable);
        command.args(["app-server", "--stdio"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        // Avoid loading project-specific configuration or starting a coding thread.
        if let Some(home) = std::env::var_os("HOME") { command.current_dir(home); }
        let mut child = command.spawn().map_err(|_| "Could not start Codex CLI. Check your installation.")?;
        let result = async {
            let mut input = child.stdin.take().ok_or("Could not contact Codex.")?;
            let mut output = BufReader::new(child.stdout.take().ok_or("Could not contact Codex.")?);
            send(&mut input, json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"voxtype","version":env!("CARGO_PKG_VERSION")}}})).await?;
            response(&mut output, 1).await?;
            send(&mut input, json!({"method":"initialized"})).await?;
            send(&mut input, json!({"id":2,"method":"getAuthStatus","params":{"includeToken":true,"refreshToken":true}})).await?;
            decode_credentials(&response(&mut output, 2).await?)
        }.await;
        let _ = child.kill().await;
        result
    }).await.map_err(|_| "Codex connection timed out. Check Codex CLI and your connection, then try again.")?
}

fn language_hint(language: &str) -> Option<&str> {
    match language {
        "multi" => None,
        "en-US" | "en-GB" => Some("en"),
        other => Some(other),
    }
}

fn parse_transcript(body: &Value) -> Result<String, String> {
    body["text"]
        .as_str()
        .filter(|s| s.len() <= 100_000)
        .map(|s| s.trim().to_owned())
        .ok_or_else(|| {
            "ChatGPT returned an invalid transcript. Your recording is kept for retry.".into()
        })
}

async fn request(
    client: &reqwest::Client,
    endpoint: &str,
    audio: Vec<u8>,
    language: &str,
    auth: &Credentials,
) -> Result<reqwest::Response, String> {
    let file = reqwest::multipart::Part::bytes(audio)
        .file_name("dictation.wav")
        .mime_str("audio/wav")
        .map_err(|_| "Could not prepare the recording.")?;
    let mut form = reqwest::multipart::Form::new().part("file", file);
    if let Some(language) = language_hint(language) {
        form = form.text("language", language.to_owned());
    }
    client.post(endpoint).bearer_auth(&auth.token).header("ChatGPT-Account-Id", &auth.account)
        .header("originator", "codex_dictation").header("User-Agent", "VoxType")
        .multipart(form).send().await
        .map_err(|_| "ChatGPT transcription could not connect or timed out. Your recording is kept for retry.".into())
}

// A 401 gets one fresh Codex session and one retry. Never fall back to another
// provider or a billable API key. Client redirects are disabled to contain auth.
async fn transcribe_with<F, Fut>(
    audio: Vec<u8>,
    language: &str,
    auth: Credentials,
    endpoint: &str,
    refresh: F,
) -> Result<String, String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Credentials, String>>,
{
    if !(45..=MAX_AUDIO_BYTES).contains(&audio.len()) {
        return Err(
            "Codex transcription needs a nonempty WAV under 20 MB. Your recording is kept.".into(),
        );
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .connect_timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "ChatGPT transcription is unavailable.")?;
    let mut response = request(&client, endpoint, audio.clone(), language, &auth).await?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        drop(response);
        response = request(&client, endpoint, audio, language, &refresh().await?).await?;
    }
    match response.status().as_u16() {
        200 => {
            let body = crate::speech::read_json::<Value>(response, 500_000).await
                .map_err(|_| "ChatGPT returned an invalid transcript. Your recording is kept for retry.")?;
            parse_transcript(&body)
        },
        401 => Err("Your ChatGPT session was rejected. Run `codex login`, then retry the saved recording.".into()),
        403 => Err("ChatGPT transcription is not available for this account. Check your subscription or select Deepgram.".into()),
        404 | 405 => Err("The experimental ChatGPT transcription endpoint is unavailable. Select Deepgram or try again later.".into()),
        413 => Err("ChatGPT rejected the recording size. Try a shorter recording or select Deepgram.".into()),
        429 => Err("ChatGPT transcription is rate limited. Wait, then retry your saved recording.".into()),
        _ => Err("ChatGPT transcription is unavailable. Your recording is kept for retry.".into()),
    }
}

pub async fn transcribe_authenticated(
    audio: Vec<u8>,
    language: &str,
    auth: Credentials,
) -> Result<String, String> {
    transcribe_with(audio, language, auth, ENDPOINT, credentials).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    fn auth() -> Credentials {
        Credentials {
            token: "test-token".into(),
            account: "test-account".into(),
        }
    }
    fn wav() -> Vec<u8> {
        let mut audio = crate::recordings::wav_header(2);
        audio.extend([1, 2]);
        audio
    }
    fn tls() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }

    // Only localhost and dummy credentials. Assert the actual multipart wire request.
    async fn server(
        responses: Vec<(u16, &'static str)>,
        language: bool,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/transcribe", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            for (status, body) in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let header_end = loop {
                    let mut buf = [0; 4096];
                    let n = socket.read(&mut buf).await.unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&buf[..n]);
                    if let Some(i) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&request[..header_end]).to_lowercase();
                assert!(headers.starts_with("post /transcribe http/1.1"));
                assert!(headers.contains("authorization: bearer test-token"));
                assert!(headers.contains("chatgpt-account-id: test-account"));
                assert!(headers.contains("originator: codex_dictation"));
                assert!(headers.contains("content-type: multipart/form-data; boundary="));
                let length: usize = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap();
                while request.len() < header_end + length {
                    let mut buf = [0; 4096];
                    let n = socket.read(&mut buf).await.unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&buf[..n]);
                }
                let body_text = String::from_utf8_lossy(&request[header_end..]);
                assert!(body_text.contains("name=\"file\"; filename=\"dictation.wav\""));
                assert!(body_text.contains("Content-Type: audio/wav"));
                assert_eq!(body_text.contains("name=\"language\""), language);
                if language {
                    assert!(body_text.contains("\r\n\r\nen\r\n"));
                }
                let response = format!("HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nLocation: http://127.0.0.1:1/must-not-follow\r\n\r\n{body}", body.len());
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (endpoint, task)
    }

    #[test]
    fn only_chatgpt_sessions_with_account_claims_and_fresh_tokens_are_accepted() {
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({"https://api.openai.com/auth":{"chatgpt_account_id":"test-account"},"exp":crate::model::now_ms()/1000+3600})).unwrap());
        let token = format!("header.{payload}.signature");
        assert!(decode_credentials(&json!({"authMethod":"chatgpt","authToken":token})).is_ok());
        for value in [
            json!({"authMethod":"apikey","authToken":token}),
            json!({"authMethod":"chatgpt"}),
            json!({"authMethod":"chatgpt","authToken":"invalid"}),
        ] {
            assert!(decode_credentials(&value).is_err());
        }
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({"https://api.openai.com/auth":{"chatgpt_account_id":"test-account"},"exp":1})).unwrap());
        assert!(decode_credentials(
            &json!({"authMethod":"chatgpt","authToken":format!("a.{payload}.b")})
        )
        .is_err());
    }

    #[tokio::test]
    async fn sends_wav_and_language_then_refreshes_once_on_401() {
        tls();
        let (endpoint, task) = server(
            vec![(401, "{}"), (200, r#"{"text":"  Recovered words  "}"#)],
            true,
        )
        .await;
        let refreshed = std::cell::Cell::new(false);
        let text = transcribe_with(wav(), "en-GB", auth(), &endpoint, || async {
            refreshed.set(true);
            Ok(auth())
        })
        .await
        .unwrap();
        task.await.unwrap();
        assert!(refreshed.get());
        assert_eq!(text, "Recovered words");
    }

    #[tokio::test]
    async fn empty_text_is_valid_but_missing_or_oversized_text_is_rejected() {
        tls();
        let (endpoint, task) = server(vec![(200, r#"{"text":" "}"#)], false).await;
        assert_eq!(
            transcribe_with(wav(), "multi", auth(), &endpoint, || async {
                panic!("Unexpected refresh")
            })
            .await
            .unwrap(),
            ""
        );
        task.await.unwrap();
        assert!(parse_transcript(&json!({})).is_err());
        assert!(parse_transcript(&json!({"text":"a".repeat(100_001)})).is_err());
    }

    #[tokio::test]
    async fn denied_accounts_rate_limits_redirects_and_bad_responses_fail_without_raw_errors() {
        tls();
        for status in [302, 403, 404, 413, 429, 500, 200] {
            let (endpoint, task) = server(
                vec![(status, r#"{"secret":"must never appear in errors"}"#)],
                true,
            )
            .await;
            let error = transcribe_with(wav(), "en", auth(), &endpoint, || async {
                panic!("Unexpected refresh")
            })
            .await
            .err()
            .unwrap();
            task.await.unwrap();
            assert!(!error.contains("secret"));
            assert!(!error.contains("must never appear"));
        }
    }

    #[tokio::test]
    async fn a_second_401_is_terminal_and_audio_limits_prevent_requests() {
        tls();
        let (endpoint, task) = server(vec![(401, "{}"), (401, "{}")], true).await;
        let error = transcribe_with(wav(), "en", auth(), &endpoint, || async { Ok(auth()) })
            .await
            .err()
            .unwrap();
        task.await.unwrap();
        assert!(error.contains("session was rejected"));
        for audio in [vec![], vec![0; MAX_AUDIO_BYTES + 1]] {
            assert!(
                transcribe_with(audio, "en", auth(), "http://127.0.0.1:1", || async {
                    panic!("Unexpected refresh")
                })
                .await
                .err()
                .unwrap()
                .contains("20 MB")
            );
        }
    }

    /// Explicit opt-in: a caller-supplied WAV fixture, never microphone capture.
    #[tokio::test]
    #[ignore = "uses the local Codex subscription and VOXTYPE_CODEX_TEST_WAV"]
    async fn live_subscription_fixture() {
        tls();
        let path = std::env::var_os("VOXTYPE_CODEX_TEST_WAV")
            .expect("Set VOXTYPE_CODEX_TEST_WAV to a synthetic speech WAV");
        let audio = std::fs::read(path).unwrap();
        let auth = credentials()
            .await
            .expect("Local Codex authentication failed");
        let text = transcribe_authenticated(audio, "en", auth)
            .await
            .expect("Live subscription transcription failed");
        assert!(
            text.to_lowercase().contains("test"),
            "Expected the synthetic fixture's test sentence"
        );
    }
}
