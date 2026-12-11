//! Provider boundary for saved-audio transcription.
use crate::{
    codex,
    model::{Settings, TranscriptionProvider},
    speech,
};
use std::time::Duration;

pub async fn recorded(
    audio: Vec<u8>,
    settings: &Settings,
    authorize: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    match settings.transcription_provider {
        TranscriptionProvider::Codex => {
            let auth = codex::credentials().await?;
            authorize()?;
            codex::transcribe_authenticated(audio, &settings.language, auth).await
        }
        TranscriptionProvider::Deepgram => deepgram(audio, settings, authorize).await,
    }
}

async fn deepgram(
    audio: Vec<u8>,
    settings: &Settings,
    authorize: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    let jwt = speech::token().await?;
    authorize()?;
    let mut url = url::Url::parse("https://api.deepgram.com/v1/listen")
        .map_err(|_| "Invalid transcription endpoint.")?;
    url.query_pairs_mut()
        .append_pair("model", "nova-3")
        .append_pair("smart_format", "true")
        .append_pair("punctuate", "true")
        .append_pair("language", &settings.language);
    for term in &settings.vocabulary {
        url.query_pairs_mut().append_pair("keyterm", term);
    }
    let response = reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Transcription unavailable.")?
        .post(url)
        .bearer_auth(jwt)
        .header("Content-Type", "audio/wav")
        .body(audio)
        .send()
        .await
        .map_err(|_| "Transcription failed. Your previous text and recording are unchanged.")?;
    if !response.status().is_success() {
        return Err("Transcription failed. Your previous text and recording are unchanged.".into());
    }
    deepgram_transcript(&speech::read_json(response, 8_000_000).await?)
}

fn deepgram_transcript(body: &serde_json::Value) -> Result<String, String> {
    let text = body["results"]["channels"][0]["alternatives"][0]["transcript"]
        .as_str()
        .unwrap_or_default()
        .trim();
    if text.is_empty() || text.len() > 100_000 {
        return Err(
            "No usable speech received. Your previous text and recording are unchanged.".into(),
        );
    }
    Ok(text.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_or_empty_regeneration_cannot_replace_a_deepgram_transcript() {
        for body in [
            serde_json::json!({"error":"offline"}),
            serde_json::json!({"results":{"channels":[{"alternatives":[{"transcript":"  "}]}]}}),
        ] {
            assert!(deepgram_transcript(&body).is_err());
        }
        assert_eq!(deepgram_transcript(&serde_json::json!({"results":{"channels":[{"alternatives":[{"transcript":"Recovered full plan"}]}]}})).unwrap(),"Recovered full plan");
    }
}
