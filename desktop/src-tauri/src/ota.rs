//! KeeMASH firmware manager: client for the node0 HTTPS OTA API
//! (`/ota/status`, `/ota/remote/status?mac=`, `/ota`, `/ota/remote`).
//! Mirrors `tools/keemash-ota-client.py`: the upload sends immutable bytes
//! (keeps the TLS socket continuously writable), the local upload may end in
//! a connection reset because node0 reboots straight onto the new slot - the
//! client then waits for the running slot to switch instead of failing.

use crate::root_service::ROOT_CERTIFICATE_PEM;
use serde_json::{json, Value};
use std::time::Duration;

const STATUS_TIMEOUT_S: u64 = 15;
const LOCAL_UPLOAD_TIMEOUT_S: u64 = 120;
const REMOTE_UPLOAD_TIMEOUT_S: u64 = 660;
const SLOT_SWITCH_TIMEOUT_S: u64 = 40;

fn ota_client(timeout_s: u64) -> Result<reqwest::blocking::Client, String> {
    let certificate = reqwest::Certificate::from_pem(ROOT_CERTIFICATE_PEM)
        .map_err(|error| format!("Embedded node0 certificate is invalid: {error}"))?;
    reqwest::blocking::Client::builder()
        .https_only(true)
        .tls_built_in_root_certs(false)
        .add_root_certificate(certificate)
        .danger_accept_invalid_hostnames(true)
        .timeout(Duration::from_secs(timeout_s))
        .build()
        .map_err(|error| format!("HTTPS client initialization failed: {error}"))
}

pub fn local_status(address: &str) -> Result<Value, String> {
    let client = ota_client(STATUS_TIMEOUT_S)?;
    let response = client
        .get(format!("https://{address}/ota/status"))
        .send()
        .map_err(|error| format!("node0 OTA status request failed: {error}"))?
        .error_for_status()
        .map_err(|error| format!("node0 OTA status rejected: {error}"))?;
    response
        .json::<Value>()
        .map_err(|error| format!("node0 OTA status is not valid JSON: {error}"))
}

pub fn remote_status(address: &str, mac: &str) -> Result<Value, String> {
    let mac = normalize_mac(mac)?;
    let client = ota_client(STATUS_TIMEOUT_S)?;
    let response = client
        .get(format!("https://{address}/ota/remote/status?mac={mac}"))
        .send()
        .map_err(|error| format!("remote OTA status request failed: {error}"))?
        .error_for_status()
        .map_err(|error| format!("remote OTA status rejected: {error}"))?;
    response
        .json::<Value>()
        .map_err(|error| format!("remote OTA status is not valid JSON: {error}"))
}

fn normalize_mac(mac: &str) -> Result<String, String> {
    let normalized = mac.trim().to_ascii_lowercase().replace(':', "");
    if normalized.len() != 12 || !normalized.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("target MAC must contain exactly 12 hexadecimal characters".into());
    }
    Ok(normalized)
}

/// Blocking upload; run on `tauri::async_runtime::spawn_blocking`.
/// `target` is "node0" (self OTA) or "remote" (a mesh child, `mac` required).
pub fn upload(
    address: &str,
    target: &str,
    mac: Option<&str>,
    path: &str,
    pin: &str,
) -> Result<Value, String> {
    if pin.trim().is_empty() {
        return Err("OTA PIN is required".into());
    }
    let firmware =
        std::fs::read(path).map_err(|error| format!("cannot read firmware file: {error}"))?;
    if firmware.is_empty() {
        return Err("firmware file is empty".into());
    }
    let (url, timeout_s, remote) = match target {
        "node0" => (
            format!("https://{address}/ota"),
            LOCAL_UPLOAD_TIMEOUT_S,
            false,
        ),
        "remote" => {
            let mac = normalize_mac(mac.ok_or("remote OTA requires a target MAC")?)?;
            (
                format!("https://{address}/ota/remote?mac={mac}&mode=auto"),
                REMOTE_UPLOAD_TIMEOUT_S,
                true,
            )
        }
        other => return Err(format!("unknown OTA target: {other}")),
    };
    let client = ota_client(timeout_s)?;
    let bytes = firmware.len();
    let send_outcome = client
        .post(&url)
        .header("X-OTA-PIN", pin.trim())
        .header("Content-Type", "application/octet-stream")
        .body(firmware)
        .send()
        .and_then(|response| {
            let status_code = response.status().as_u16();
            response.text().map(|body| (status_code, body))
        });

    match send_outcome {
        Ok((status_code, body)) if (200..300).contains(&status_code) => {
            let message = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|value| {
                    value
                        .get("message")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_else(|| {
                    let trimmed = body.trim();
                    if trimmed.is_empty() {
                        "OTA request accepted".to_string()
                    } else {
                        trimmed.chars().take(300).collect()
                    }
                });
            if remote {
                return Ok(
                    json!({ "status_code": status_code, "message": message, "bytes": bytes }),
                );
            }
            // Local OTA: node0 reboots onto the new slot by itself; confirm it.
            match wait_for_slot_switch(address, &client) {
                Some(status) => Ok(json!({
                    "status_code": status_code,
                    "message": format!("uploaded {bytes} bytes; node0 rebooted onto the new slot"),
                    "slot": status,
                })),
                None => Ok(json!({
                    "status_code": status_code,
                    "message": "upload accepted; node0 slot switch not confirmed within the wait window",
                    "bytes": bytes,
                })),
            }
        }
        Ok((status_code, body)) => {
            let trimmed: String = body.trim().chars().take(300).collect();
            if !remote {
                // The ESP HTTPS server can reset the socket while rebooting.
                if let Some(_status) = wait_for_slot_switch(address, &client) {
                    return Ok(json!({
                        "status_code": status_code,
                        "message": format!("upload streamed; node0 rebooted onto the new slot (HTTP {status_code} response reset)"),
                    }));
                }
            }
            Err(format!("OTA HTTP {status_code}: {trimmed}"))
        }
        Err(error) => {
            if !remote {
                if let Some(_status) = wait_for_slot_switch(address, &client) {
                    return Ok(json!({
                        "message": format!("connection reset during upload; node0 rebooted onto the new slot ({error})"),
                        "bytes": bytes,
                    }));
                }
            }
            Err(format!("OTA upload failed: {error}"))
        }
    }
}

fn wait_for_slot_switch(address: &str, client: &reqwest::blocking::Client) -> Option<Value> {
    let baseline = client
        .get(format!("https://{address}/ota/status"))
        .send()
        .ok()?
        .json::<Value>()
        .ok()?;
    let previous = baseline
        .get("running_label")
        .and_then(Value::as_str)?
        .to_string();
    let deadline = std::time::Instant::now() + Duration::from_secs(SLOT_SWITCH_TIMEOUT_S);
    while std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_secs(2));
        if let Ok(status) = client
            .get(format!("https://{address}/ota/status"))
            .send()
            .and_then(|response| response.json::<Value>())
        {
            let running = status
                .get("running_label")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !running.is_empty() && running != previous {
                return Some(status);
            }
        }
    }
    None
}
