//! Голос дому: G6 voice unit (LG G6 + Piper TTS) — телефон-динамік дому.
//!
//! The unit runs headless Android with a busybox httpd listener: POST the raw
//! text and it synthesizes (RTF ~1.6) and speaks on BOTH speakers. The unit
//! enforces its own night mode (22:00–06:59: normal → silent, urgent → тихо),
//! caches repeats by md5 and serializes synthesis with a lock.
//! Ops doc: C:\mtk-job\g6\voice-unit.md

use serde::Serialize;
use std::time::Duration;

const VOICE_BASE: &str = "http://192.168.1.11:8080";
const SAY_PATH: &str = "/cgi-bin/say.sh";
const VOICE_KEY: &str = "km-g6-vo1ce";
const MAX_TEXT_CHARS: usize = 2000;
const SAY_TIMEOUT_S: u64 = 90; // синтез RTF ~1.6 + можливий лок на юніті
const STATUS_TIMEOUT_S: u64 = 4;

#[derive(Debug, Clone, Serialize)]
pub struct VoiceStatus {
    pub online: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct VoiceSayResult {
    pub ok: bool,
    pub reply: String,
}

fn client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|error| format!("voice client init failed: {error}"))
}

/// Чи живий юніт: GET кореня httpd (індекс без побічних ефектів — нічого не говорить).
pub async fn status() -> VoiceStatus {
    let client = match client(Duration::from_secs(STATUS_TIMEOUT_S)) {
        Ok(client) => client,
        Err(error) => {
            return VoiceStatus {
                online: false,
                detail: error,
            }
        }
    };
    match client.get(VOICE_BASE).send().await {
        Ok(response) => VoiceStatus {
            online: response.status().is_success(),
            detail: format!("HTTP {}", response.status()),
        },
        Err(error) => VoiceStatus {
            online: false,
            detail: error.to_string(),
        },
    }
}

/// Промовити текст. `urgent` обходить нічний режим юніта, `volume` 0..15.
pub async fn say(text: &str, urgent: bool, volume: Option<i64>) -> Result<VoiceSayResult, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("voice.say requires non-empty text".into());
    }
    let body = if text.chars().count() > MAX_TEXT_CHARS {
        let mut cut: String = text.chars().take(MAX_TEXT_CHARS).collect();
        cut.push('…');
        cut
    } else {
        text.to_string()
    };
    let mut url = format!("{VOICE_BASE}{SAY_PATH}?k={VOICE_KEY}");
    if urgent {
        url.push_str("&p=urgent");
    }
    if let Some(volume) = volume {
        url.push_str(&format!("&v={}", volume.clamp(0, 15)));
    }
    let client = client(Duration::from_secs(SAY_TIMEOUT_S))?;
    let response = client
        .post(&url)
        .body(body)
        .send()
        .await
        .map_err(|error| format!("G6 недосяжний: {error}"))?;
    let code = response.status();
    let body = response
        .text()
        .await
        .map_err(|error| format!("G6 відповідь не прочиталась: {error}"))?
        .trim()
        .to_string();
    Ok(VoiceSayResult {
        ok: code.is_success(),
        reply: if body.is_empty() {
            format!("HTTP {code}")
        } else {
            body
        },
    })
}
