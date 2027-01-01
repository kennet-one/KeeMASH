//! Живе дзеркалення звуку ноутбука на G6-юніт (ultra-low-latency релей).
//!
//! Ланцюг: WASAPI loopback (cpal) → моно s16 → UDP 8090 на kmrelay (root-daemon
//! на G6, фронтенд MultiMedia5 → SLIMBUS_0_RX → обидва динаміки). Контроль —
//! UDP 8091 з ключем: `on <rate>` / `off` / `vol N` / `status`. Гучність релея
//! тримає сам daemon (квадратичний коефіцієнт від шкали 0..25), ноут шле
//! повну шкалу. 3с тиші → daemon сам закривається.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::Serialize;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::voice::VOICE_KEY;

const RELAY_ADDR: &str = "192.168.1.11";
const AUDIO_PORT: u16 = 8090;
const CTRL_PORT: u16 = 8091;

#[derive(Debug, Clone, Serialize)]
pub struct StreamStatus {
    /// Локальний захват живий (тумблер у віджеті = true).
    pub active: bool,
    /// Відповідь демона: "relay up=..s bytes=.." або "idle".
    pub relay: String,
}

/// cpal::Stream тримає сире розрихування (не Send) — нам треба лише drop з іншого потоку.
struct SendStream(#[allow(dead_code)] cpal::Stream);
unsafe impl Send for SendStream {}

struct StreamHandle {
    stop: Arc<AtomicBool>,
    stream: SendStream,
    sent: Arc<AtomicU64>,
    started_at: Instant,
    rate: u32,
    volume: i64,
}

static HANDLE: OnceLock<Mutex<Option<StreamHandle>>> = OnceLock::new();

fn handle() -> &'static Mutex<Option<StreamHandle>> {
    HANDLE.get_or_init(|| Mutex::new(None))
}

/// UDP-команда демону з очікуванням відповіді.
fn ctrl_cmd(cmd: &str) -> Result<String, String> {
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|error| format!("bind: {error}"))?;
    sock.set_read_timeout(Some(Duration::from_millis(1500)))
        .map_err(|error| format!("timeout: {error}"))?;
    let payload = format!("{VOICE_KEY} {cmd}");
    sock.send_to(payload.as_bytes(), (RELAY_ADDR, CTRL_PORT))
        .map_err(|error| format!("G6 недосяжний: {error}"))?;
    let mut buf = [0u8; 128];
    match sock.recv_from(&mut buf) {
        Ok((n, _)) => Ok(String::from_utf8_lossy(&buf[..n]).trim().to_string()),
        Err(error) => Err(format!("kmrelay не відповів: {error}")),
    }
}

fn ctrl_fire(cmd: &str) {
    let _ = ctrl_cmd(cmd);
}

/// Увімкнути дзеркало: loopback-захват системного звуку → моно → UDP на G6.
pub fn start(volume: i64) -> Result<StreamStatus, String> {
    {
        let guard = handle().lock().map_err(|_| "poisoned")?;
        if guard.is_some() {
            return Ok(StreamStatus {
                active: true,
                relay: "already".into(),
            });
        }
    }

    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or("Не знайшов аудіовиходу для loopback-захвату")?;
    let supported = device
        .default_output_config()
        .map_err(|error| format!("Формат виходу не читнеться: {error}"))?;
    if supported.sample_format() != cpal::SampleFormat::F32 {
        return Err("Loopback очікує f32 мікс-формат WASAPI".into());
    }
    let mut config: cpal::StreamConfig = supported.into();
    // 5мс період колбеків (дефолт ~10мс): мінус ще ~5мс латентності дзеркала
    config.buffer_size = cpal::BufferSize::Fixed(240);
    let channels = config.channels.min(8) as usize;
    let rate = config.sample_rate.0;

    // підняти релей ДО старту захоплення
    let on = ctrl_cmd(&format!("on {rate}"))?;
    if on.starts_with("ok") {
        // гучність релея = слайдер
        ctrl_fire(&format!("vol {}", volume.clamp(0, 25)));
    } else {
        return Err(format!("kmrelay: {on}"));
    }

    let sock = Arc::new(UdpSocket::bind("0.0.0.0:0").map_err(|error| format!("bind: {error}"))?);
    sock.connect((RELAY_ADDR, AUDIO_PORT))
        .map_err(|error| format!("connect: {error}"))?;

    let stop = Arc::new(AtomicBool::new(false));
    let sent = Arc::new(AtomicU64::new(0));
    let stop_cb = Arc::clone(&stop);
    let sent_cb = Arc::clone(&sent);
    let err_cb = |error| eprintln!("[voice_stream] {error}");

    let stream = device
        .build_input_stream(
            &config,
            move |data: &[f32], _| {
                if stop_cb.load(Ordering::Relaxed) {
                    return;
                }
                // N каналів f32 → моно s24 ЗЛІВА-ВИРІВНЯНЕ у 32-бітному слоті
                // (конвенція QCOM ADSP low-latency графа: 24 біти MSB-aligned).
                let mut frame = Vec::with_capacity(960);
                for chunk in data.chunks(channels) {
                    let sum: f32 = chunk.iter().sum();
                    let mono = (sum / chunk.len() as f32).clamp(-1.0, 1.0);
                    let v24 = (mono * 8388607.0) as i32;
                    frame.extend_from_slice(&(v24 << 8).to_le_bytes());
                    if frame.len() >= 960 {
                        if sock.send(&frame).is_ok() {
                            sent_cb.fetch_add(frame.len() as u64, Ordering::Relaxed);
                        }
                        frame.clear();
                    }
                }
                if !frame.is_empty() && sock.send(&frame).is_ok() {
                    sent_cb.fetch_add(frame.len() as u64, Ordering::Relaxed);
                }
            },
            err_cb,
            None,
        )
        .map_err(|error| {
            ctrl_fire("off");
            format!("loopback-захват не стартував: {error}")
        })?;
    stream.play().map_err(|error| {
        ctrl_fire("off");
        format!("play: {error}")
    })?;

    let started_at = Instant::now();
    let mut guard = handle().lock().map_err(|_| "poisoned")?;
    *guard = Some(StreamHandle {
        stop,
        stream: SendStream(stream),
        sent,
        started_at,
        rate,
        volume: volume.clamp(0, 25),
    });
    Ok(StreamStatus {
        active: true,
        relay: on,
    })
}

/// Вимкнути дзеркало.
pub fn stop() -> Result<StreamStatus, String> {
    let stopped = {
        let mut guard = handle().lock().map_err(|_| "poisoned")?;
        match guard.take() {
            Some(h) => {
                h.stop.store(true, Ordering::Relaxed);
                drop(h.stream); // cpal-потік зупиняється з дропом Stream
                true
            }
            None => false,
        }
    };
    if stopped {
        ctrl_fire("off");
    }
    status()
}

/// Стан: локальний захват + відповідь демона. Якщо захват живий, а сесія
/// на демоні лежить idle (ребут телефона, рестарт демона) — саме перезапускаємо
/// релей з тим самим рівнем гучності (self-heal через poll віджета).
pub fn status() -> Result<StreamStatus, String> {
    let (active, up, sent, rate, volume) = {
        let guard = handle().lock().map_err(|_| "poisoned")?;
        match guard.as_ref() {
            Some(h) => (
                true,
                h.started_at.elapsed().as_secs(),
                h.sent.load(Ordering::Relaxed),
                h.rate,
                h.volume,
            ),
            None => (false, 0, 0, 0, 0),
        }
    };
    let mut relay = ctrl_cmd("status").unwrap_or_else(|error| format!("недосяжний: {error}"));
    if active && !relay.starts_with("relay") {
        if let Ok(on) = ctrl_cmd(&format!("on {rate}")) {
            if on.starts_with("ok") {
                let _ = ctrl_cmd(&format!("vol {volume}"));
            }
            relay = ctrl_cmd("status").unwrap_or(on);
        }
    }
    let relay = if active {
        format!("{relay} sent={sent} up={up}s")
    } else {
        relay
    };
    Ok(StreamStatus { active, relay })
}

/// Гучність релея (0..25) — живий рух слайдера під час дзеркала.
pub fn set_volume(volume: i64) -> Result<String, String> {
    let reply = ctrl_cmd(&format!("vol {}", volume.clamp(0, 25)))?;
    Ok(reply)
}
