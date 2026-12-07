// SPDX-License-Identifier: GPL-3.0-or-later
//! Physical Raspberry Pi display controls (backlight and framebuffer blanking).
//!
//! This is deliberately separate from the HDMI/KMS camera-wall power control:
//! SPI displays commonly expose a backlight under /sys/class/backlight and a
//! framebuffer blank switch under /sys/class/graphics.

use std::fs;
use std::path::{Path, PathBuf};

use axum::{extract::State, Json};
use serde::{Deserialize, Serialize};

use crate::http_api::errors::ApiError;
use crate::http_api::state::AppState;

#[derive(Debug, Clone, Serialize)]
pub struct MonitorDisplayStatus {
    pub available: bool,
    pub backlight_device: Option<String>,
    pub brightness_percent: Option<u8>,
    pub brightness: Option<u64>,
    pub max_brightness: Option<u64>,
    pub brightness_supported: bool,
    pub powered: Option<bool>,
    pub power_supported: bool,
    pub framebuffer_blank_supported: bool,
    pub message: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct MonitorDisplayPatch {
    pub brightness_percent: Option<u8>,
    pub powered: Option<bool>,
}

fn backlight_root() -> PathBuf {
    std::env::var_os("WALLVISION_BACKLIGHT_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/sys/class/backlight"))
}

fn framebuffer_blank_path() -> PathBuf {
    std::env::var_os("WALLVISION_FRAMEBUFFER_BLANK")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/sys/class/graphics/fb1/blank"))
}

fn first_backlight() -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = fs::read_dir(backlight_root())
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.join("brightness").is_file() && path.join("max_brightness").is_file())
        .collect();
    entries.sort();
    entries.into_iter().next()
}

fn read_number(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn percent(value: u64, maximum: u64) -> Option<u8> {
    if maximum == 0 {
        return None;
    }
    Some(((value.saturating_mul(100) + maximum / 2) / maximum).min(100) as u8)
}

fn status_snapshot() -> MonitorDisplayStatus {
    let backlight = first_backlight();
    let brightness = backlight
        .as_ref()
        .and_then(|path| read_number(&path.join("brightness")));
    let maximum = backlight
        .as_ref()
        .and_then(|path| read_number(&path.join("max_brightness")));
    let bl_power_path = backlight.as_ref().map(|path| path.join("bl_power"));
    let bl_power = bl_power_path.as_ref().and_then(|path| read_number(path));
    let blank_path = framebuffer_blank_path();
    let blank = read_number(&blank_path);
    let power_supported = bl_power.is_some() || blank.is_some();
    let powered = bl_power
        .map(|value| value == 0)
        .or_else(|| blank.map(|value| value == 0))
        .or_else(|| brightness.zip(maximum).map(|(value, _)| value > 0));
    let available = backlight.is_some() || blank.is_some();

    MonitorDisplayStatus {
        available,
        backlight_device: backlight
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned()),
        brightness_percent: brightness
            .zip(maximum)
            .and_then(|(value, max)| percent(value, max)),
        brightness,
        max_brightness: maximum,
        brightness_supported: brightness.is_some() && maximum.unwrap_or(0) > 0,
        powered,
        power_supported,
        framebuffer_blank_supported: blank.is_some(),
        message: if available {
            "Физический дисплей обнаружен.".into()
        } else {
            "Управляемый backlight или framebuffer blank не обнаружен; HDMI/KMS управляется отдельно."
                .into()
        },
    }
}

pub async fn get_display(
    State(_state): State<AppState>,
) -> Json<MonitorDisplayStatus> {
    Json(status_snapshot())
}

pub async fn set_display(
    State(_state): State<AppState>,
    Json(patch): Json<MonitorDisplayPatch>,
) -> Result<Json<MonitorDisplayStatus>, ApiError> {
    if patch.brightness_percent.is_none() && patch.powered.is_none() {
        return Err(ApiError::bad_request(
            "Укажите brightness_percent и/или powered.",
        ));
    }

    if let Some(value) = patch.brightness_percent {
        if value > 100 {
            return Err(ApiError::bad_request("brightness_percent должен быть от 0 до 100."));
        }
        let path = first_backlight().ok_or_else(|| {
            ApiError::Unavailable("Backlight этого дисплея не обнаружен.".into())
        })?;
        let maximum = read_number(&path.join("max_brightness"))
            .filter(|maximum| *maximum > 0)
            .ok_or_else(|| {
                ApiError::Unavailable("Не удалось определить max_brightness.".into())
            })?;
        let raw = (maximum.saturating_mul(value as u64) + 50) / 100;
        fs::write(path.join("brightness"), raw.to_string()).map_err(|error| {
            ApiError::Unavailable(format!("Не удалось изменить яркость: {error}"))
        })?;
    }

    if let Some(powered) = patch.powered {
        let backlight_power = first_backlight().map(|path| path.join("bl_power"));
        let target = backlight_power
            .filter(|path| path.exists())
            .unwrap_or_else(framebuffer_blank_path);
        if !target.exists() {
            return Err(ApiError::Unavailable(
                "У этого дисплея нет доступного механизма физического выключения.".into()
            ));
        }
        let value = if target.file_name().is_some_and(|name| name == "bl_power") {
            if powered {
                "0"
            } else {
                "4"
            }
        } else if powered {
            "0"
        } else {
            "1"
        };
        fs::write(&target, value).map_err(|error| {
            ApiError::Unavailable(format!("Не удалось изменить питание дисплея: {error}"))
        })?;
    }

    Ok(Json(status_snapshot()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brightness_percentage_is_rounded_and_bounded() {
        assert_eq!(percent(0, 255), Some(0));
        assert_eq!(percent(128, 255), Some(50));
        assert_eq!(percent(255, 255), Some(100));
        assert_eq!(percent(500, 255), Some(100));
        assert_eq!(percent(1, 0), None);
    }
}
