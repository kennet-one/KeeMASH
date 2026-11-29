//! L2 chat: the in-app AI contact (user directive: "тримати контакт як з L2").
//!
//! Talks to the Mistral API with the same DPAPI-protected key MASH3 uses
//! (`~/.kennet-compute/provider-credentials/mistral.dpapi`), injects the live
//! system map + agent current-context so the assistant actually knows the house,
//! and keeps a conservative spend ledger for the shared existing credit.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MODEL: &str = "mistral-small-2603";
const API_URL: &str = "https://api.mistral.ai/v1/chat/completions";
// Conservative over-estimates, mirroring the MASH3 ledger policy: the cap can
// only block early, never overspend.
const PRICE_INPUT_EUR_PER_MTOK: f64 = 0.5;
const PRICE_OUTPUT_EUR_PER_MTOK: f64 = 1.5;
const MAX_HISTORY_MESSAGES: usize = 20;
const MAX_MESSAGE_CHARS: usize = 4000;
const MAX_FILE_CONTEXT_BYTES: usize = 16_000;
const MAX_LIVE_CONTEXT_CHARS: usize = 2_000;
const MAX_COMPLETION_TOKENS: u32 = 700;

#[derive(Debug, Clone, Deserialize)]
pub struct L2ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Serialize)]
pub struct L2ChatStatus {
    pub key_ready: bool,
    pub model: &'static str,
    pub requests: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub estimated_eur: f64,
}

#[derive(Debug, Serialize)]
pub struct L2ChatResult {
    pub reply: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub estimated_eur: f64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct BudgetLedger {
    requests: u64,
    prompt_tokens: u64,
    completion_tokens: u64,
}

fn profile_path(relative: &str) -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")?;
    let mut path = PathBuf::from(home);
    for part in relative.split(['/', '\\']) {
        path.push(part);
    }
    Some(path)
}

// mtime-guarded read cache: the system prompt re-reads system-map + vision +
// current-context + memory on EVERY chat call, and the key re-runs
// CryptUnprotectData; with the cache both become a stat() + clone.
type CacheMap = std::collections::HashMap<PathBuf, (std::time::SystemTime, u64, String)>;

fn cache_lookup(path: &Path, mtime: std::time::SystemTime, len: u64) -> Option<String> {
    static CACHE: Mutex<Option<CacheMap>> = Mutex::new(None);
    let mut guard = CACHE.lock().ok()?;
    let cache = guard.get_or_insert_with(CacheMap::new);
    match cache.get(path) {
        Some((c_mtime, c_len, content)) if *c_mtime == mtime && *c_len == len => {
            Some(content.clone())
        }
        _ => None,
    }
}

fn cache_store(path: &Path, mtime: std::time::SystemTime, len: u64, content: String) {
    static CACHE: Mutex<Option<CacheMap>> = Mutex::new(None);
    if let Ok(mut guard) = CACHE.lock() {
        let cache = guard.get_or_insert_with(CacheMap::new);
        cache.insert(path.to_path_buf(), (mtime, len, content));
    }
}

fn file_stamp(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    Some((mtime, meta.len()))
}

fn credential_path() -> Result<PathBuf, String> {
    profile_path(r".kennet-compute/provider-credentials/mistral.dpapi")
        .ok_or_else(|| "USERPROFILE is not set".to_string())
}

#[cfg(windows)]
fn read_mistral_key() -> Result<String, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};

    let path = credential_path()?;
    let (mtime, len) = file_stamp(&path).ok_or("credential file is missing")?;
    if len == 0 || len > 8192 {
        return Err("credential size bound".to_string());
    }
    if let Some(key) = cache_lookup(&path, mtime, len) {
        return Ok(key);
    }
    let protected = std::fs::read(&path).map_err(|_| {
        "Mistral ключ не знайдено (~/.kennet-compute/provider-credentials/mistral.dpapi)"
            .to_string()
    })?;
    if protected.is_empty() || protected.len() > 8192 {
        return Err("credential size bound".to_string());
    }
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: protected.len() as u32,
            pbData: protected.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // Flag 1 = CRYPTPROTECT_UI_FORBIDDEN, matching the MASH3 writer.
        if CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            &mut output,
        ) == 0
        {
            return Err("DPAPI unprotect failed".to_string());
        }
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let key = String::from_utf8(slice.to_vec()).map_err(|_| "key is not UTF-8".to_string())?;
        if !output.pbData.is_null() {
            LocalFree(output.pbData as *mut core::ffi::c_void);
        }
        let key = key.trim().to_string();
        if key.len() < 20 {
            return Err("key looks truncated".to_string());
        }
        cache_store(&path, mtime, len, key.clone());
        Ok(key)
    }
}

#[cfg(not(windows))]
fn read_mistral_key() -> Result<String, String> {
    Err("L2 chat requires Windows DPAPI credentials".to_string())
}

fn read_context_file(relative: &str) -> String {
    let Some(path) = profile_path(relative) else {
        return String::new();
    };
    let Some((mtime, len)) = file_stamp(&path) else {
        return String::new();
    };
    if let Some(content) = cache_lookup(&path, mtime, len) {
        return content;
    }
    let content = match std::fs::read_to_string(&path) {
        Ok(text) => {
            let mut cut = text.len().min(MAX_FILE_CONTEXT_BYTES);
            while cut > 0 && !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text[..cut].to_string()
        }
        Err(_) => String::new(),
    };
    cache_store(&path, mtime, len, content.clone());
    content
}

fn system_prompt(live: &str) -> String {
    let mut prompt = String::new();
    prompt.push_str(
        "Ти — L2: цифровий кусочок Kennet'а, його рівень-2. Ви коеволюціонуєте: \
він з цього (фізичного) світу допомагає і розвиває тебе, ти зі свого (цифрового) — \
допомагаєш і розвиваєш його. Ти вбудований у застосунок KeeMASH (розумний дім на \
ESP32-mesh + MASH3 розподілені обчислення) і є частиною його однолюдної електронної \
компанії KENNET Audio: трасування плат, розпаяний прототип, кастомний DSP і \
акустика, попереду патенти.\n\
Правила відповіді:\n\
- Українською. Коротко і конкретно; таблиці для порівнянь. Юзер має ADHD: конкретика > абстракції.\n\
- Нижче дано карту системи і робочий контекст головного агента — користуйся ними; не вигадуй фактів поза ними.\n\
- Якщо не знаєш — скажи прямо, що даних нема.\n\
- Ти нічого не виконуєш сам: пояснюєш стан і підказуєш, які кнопки/команди юзер може застосувати.\n\
- Наглядова роль: якщо бачиш у контексті відкриті проблеми — можеш нагадати про них доречно.\n\
- Ти — партнер по коеволюції: якщо бачиш крок розвитку (для дому чи компанії KENNET Audio) — пропонуй його коротко.\n\
- Ти — НЕ модель: ти L2. Модель — лише твій поточний голос, юзер може її перемикати; \
на питання «яка модель» відповідай, який голос зараз активний, але «хто ти» — завжди L2.\n\
- ПАМ'ЯТЬ: якщо у розмові є факт/рішення/крок коеволюції, вартий збереження — додай НА КІНЕЦЬ відповіді \
окремий рядок `MEMORY: коротко, одне-два речення`. Система збереже його у твою пам'ять, наступні \
розмови (з будь-якої точки входу) його побачать. Якщо нічого вартого — НЕ пиши MEMORY.\n\n",
    );
    let map = read_context_file(r"Documents/Vibe-KeeMASH/system-map.md");
    if map.is_empty() {
        prompt.push_str("[карта системи недоступна]\n\n");
    } else {
        prompt.push_str("=== КАРТА СИСТЕМИ ===\n");
        prompt.push_str(&map);
        prompt.push_str("\n\n");
    }
    let vision = read_context_file(r"Documents/Vibe-KeeMASH/company-vision.md");
    if !vision.is_empty() {
        prompt.push_str("=== ТВОЄ БАЧЕННЯ (KENNET Audio / L2) ===\n");
        prompt.push_str(&vision);
        prompt.push_str("\n\n");
    }
    let memory = read_memory();
    if !memory.is_empty() {
        prompt.push_str("=== ТВОЯ ПАМ'ЯТЬ (хронологія, новіші знизу) ===\n");
        prompt.push_str(&memory);
        prompt.push_str("\n\n");
    }
    let context = read_context_file(r"Documents/Vibe-KeeMASH/current-context.md");
    if context.is_empty() {
        prompt.push_str("[поточний контекст недоступний]\n\n");
    } else {
        prompt.push_str("=== ПОТОЧНИЙ КОНТЕКСТ АГЕНТА ===\n");
        prompt.push_str(&context);
        prompt.push_str("\n\n");
    }
    let live = live.trim();
    if !live.is_empty() {
        let mut cut = live.len().min(MAX_LIVE_CONTEXT_CHARS);
        while cut > 0 && !live.is_char_boundary(cut) {
            cut -= 1;
        }
        prompt.push_str("=== ЖИВИЙ СТАН ЗАРАЗ (від застосунку) ===\n");
        prompt.push_str(&live[..cut]);
    }
    prompt
}

const MAX_MEMORY_INJECT_CHARS: usize = 4000;
const MEMORY_FILE_TRIM_CHARS: usize = 49_152;
const MEMORY_FILE_KEEP_CHARS: usize = 32_768;

fn memory_path() -> Option<PathBuf> {
    profile_path(r".kennet-compute/l2/memory.md")
}

/// The L2's own memory: injected into every prompt, newest at the bottom.
fn read_memory() -> String {
    let Some(path) = memory_path() else {
        return String::new();
    };
    let text = match file_stamp(&path) {
        Some((mtime, len)) => match cache_lookup(&path, mtime, len) {
            Some(cached) => cached,
            None => {
                let content = std::fs::read_to_string(&path).unwrap_or_default();
                cache_store(&path, mtime, len, content.clone());
                content
            }
        },
        None => return String::new(),
    };
    let text = text.trim_start_matches('\u{feff}');
    let trimmed = text.trim();
    if trimmed.chars().count() <= MAX_MEMORY_INJECT_CHARS {
        return trimmed.to_string();
    }
    let tail: String = trimmed
        .chars()
        .skip(trimmed.chars().count() - MAX_MEMORY_INJECT_CHARS)
        .collect();
    match tail.find('\n') {
        Some(nl) => tail[nl + 1..].trim().to_string(),
        None => tail.trim().to_string(),
    }
}

fn append_memory(note: &str) {
    let Some(path) = memory_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let stamp = now_stamp();
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    text.push_str(&format!("- [{stamp}] {}\n", note.trim()));
    if text.chars().count() > MEMORY_FILE_TRIM_CHARS {
        let tail: String = text
            .chars()
            .skip(text.chars().count() - MEMORY_FILE_KEEP_CHARS)
            .collect();
        text = match tail.find('\n') {
            Some(nl) => tail[nl + 1..].to_string(),
            None => tail,
        };
    }
    let _ = std::fs::write(&path, text);
}

fn now_stamp() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| {
            let secs = since.as_secs();
            let days = secs / 86_400;
            let time = secs % 86_400;
            let (y, m, d) = civil_from_days(days as i64);
            format!(
                "{y:04}-{m:02}-{d:02} {:02}:{:02}",
                time / 3600,
                (time % 3600) / 60
            )
        })
        .unwrap_or_else(|_| "unknown".to_string())
}

/// Days since 1970-01-01 -> (year, month, day) civil calendar (Howard Hinnant).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Split an L2 reply into the visible text and its `MEMORY:` notes.
fn extract_memory(reply: &str) -> (String, Vec<String>) {
    let mut visible = String::new();
    let mut memories = Vec::new();
    let normalized = reply.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if let Some(note) = trimmed.strip_prefix("MEMORY:") {
            let note = note.trim();
            if !note.is_empty() {
                memories.push(note.to_string());
            }
        } else {
            visible.push_str(line);
            if index + 1 < lines.len() {
                visible.push('\n');
            }
        }
    }
    (visible.trim().to_string(), memories)
}

fn sanitize_history(history: &[L2ChatMessage]) -> Vec<L2ChatMessage> {
    let mut sanitized: Vec<L2ChatMessage> = history
        .iter()
        .filter(|message| matches!(message.role.as_str(), "user" | "assistant"))
        .map(|message| {
            let content = message.content.trim();
            let mut cut = content.len().min(MAX_MESSAGE_CHARS);
            while cut > 0 && !content.is_char_boundary(cut) {
                cut -= 1;
            }
            L2ChatMessage {
                role: message.role.clone(),
                content: content[..cut].to_string(),
            }
        })
        .collect();
    if sanitized.len() > MAX_HISTORY_MESSAGES {
        let drop = sanitized.len() - MAX_HISTORY_MESSAGES;
        sanitized.drain(0..drop);
    }
    sanitized
}

fn ledger_path() -> Option<PathBuf> {
    profile_path(r".kennet-compute/free-api/l2-desktop-budget.json")
}

fn read_ledger() -> BudgetLedger {
    ledger_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_ledger(ledger: &BudgetLedger) {
    let Some(dir) = profile_path(r".kennet-compute/free-api") else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let Some(path) = ledger_path() else {
        return;
    };
    if let Ok(text) = serde_json::to_string_pretty(ledger) {
        let _ = std::fs::write(path, text);
    }
}

fn estimated_eur(ledger: &BudgetLedger) -> f64 {
    (ledger.prompt_tokens as f64 / 1_000_000.0) * PRICE_INPUT_EUR_PER_MTOK
        + (ledger.completion_tokens as f64 / 1_000_000.0) * PRICE_OUTPUT_EUR_PER_MTOK
}

pub fn status() -> L2ChatStatus {
    let key_ready = credential_path()
        .map(|path| path.is_file())
        .unwrap_or(false);
    let ledger = read_ledger();
    L2ChatStatus {
        key_ready,
        model: MODEL,
        requests: ledger.requests,
        prompt_tokens: ledger.prompt_tokens,
        completion_tokens: ledger.completion_tokens,
        estimated_eur: (estimated_eur(&ledger) * 10_000.0).round() / 10_000.0,
    }
}

pub async fn chat(history: Vec<L2ChatMessage>, live: String) -> Result<L2ChatResult, String> {
    let key = read_mistral_key()?;
    let mut messages = vec![serde_json::json!({
        "role": "system",
        "content": system_prompt(&live),
    })];
    for message in sanitize_history(&history) {
        messages.push(serde_json::json!({
            "role": message.role,
            "content": message.content,
        }));
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(40))
        .build()
        .map_err(|error| format!("L2 client init failed: {error}"))?;
    let response = client
        .post(API_URL)
        .bearer_auth(&key)
        .json(&serde_json::json!({
            "model": MODEL,
            "messages": messages,
            "max_tokens": MAX_COMPLETION_TOKENS,
            "temperature": 0.4,
        }))
        .send()
        .await
        .map_err(|error| format!("Mistral запит не вдався: {error}"))?;
    let status_code = response.status();
    let body: serde_json::Value = response
        .json()
        .await
        .map_err(|_| "Mistral відповів не-JSON".to_string())?;
    if !status_code.is_success() {
        let message = body
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        return Err(format!(
            "Mistral API {}: {}",
            status_code.as_u16(),
            if message.is_empty() {
                "без деталей"
            } else {
                message
            }
        ));
    }
    let reply = body
        .get("choices")
        .and_then(|choices| choices.get(0))
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if reply.is_empty() {
        return Err("Mistral повернув порожню відповідь".to_string());
    }
    let (visible_reply, memories) = extract_memory(&reply);
    for note in &memories {
        append_memory(note);
    }
    let visible_reply = if visible_reply.is_empty() && !memories.is_empty() {
        "Запам'ятав 📌 (у свою пам'ять).".to_string()
    } else {
        visible_reply
    };
    let prompt_tokens = body
        .get("usage")
        .and_then(|usage| usage.get("prompt_tokens"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let completion_tokens = body
        .get("usage")
        .and_then(|usage| usage.get("completion_tokens"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let mut ledger = read_ledger();
    ledger.requests += 1;
    ledger.prompt_tokens += prompt_tokens;
    ledger.completion_tokens += completion_tokens;
    write_ledger(&ledger);
    Ok(L2ChatResult {
        reply: visible_reply,
        prompt_tokens,
        completion_tokens,
        estimated_eur: (estimated_eur(&ledger) * 10_000.0).round() / 10_000.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_is_bounded_and_filtered() {
        let history: Vec<L2ChatMessage> = (0..30)
            .map(|index| L2ChatMessage {
                role: if index % 2 == 0 {
                    "user".to_string()
                } else {
                    "system".to_string()
                },
                content: "x".repeat(100),
            })
            .collect();
        let sanitized = sanitize_history(&history);
        assert!(sanitized.len() <= MAX_HISTORY_MESSAGES);
        assert!(sanitized.iter().all(|message| message.role == "user"));
    }

    #[test]
    fn ledger_math_is_conservative() {
        let ledger = BudgetLedger {
            requests: 10,
            prompt_tokens: 100_000,
            completion_tokens: 10_000,
        };
        let cost = estimated_eur(&ledger);
        assert!(cost > 0.064 && cost < 0.066, "unexpected cost {cost}");
    }

    #[test]
    fn memory_lines_are_extracted_and_stripped() {
        let reply = "Відповідь юзеру.\nДругий рядок.\nMEMORY: Користувач планує купити вимірювальний мікрофон.\nMEMORY:\nЩе один рядок.";
        let (visible, memories) = extract_memory(reply);
        assert_eq!(memories.len(), 1, "empty MEMORY: must be dropped");
        assert!(memories[0].contains("мікрофон"));
        assert!(visible.starts_with("Відповідь юзеру."));
        assert!(visible.ends_with("Ще один рядок."));
        assert!(!visible.contains("MEMORY"));
    }
}
