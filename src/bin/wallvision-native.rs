//! Hardware renderer using the upstream FFmpeg + DRM/KMS pipeline.
//! Adapts the fork's panels schema and optionally displays one camera fullscreen.

use serde::Serialize;
use std::collections::HashMap;
use wallvision::config::{Config, FeedConfig, PanelConfig, ViewportConfig};

#[derive(Serialize)]
struct NativeConfig<'a> {
    rotation_interval: u64,
    spacing: u32,
    background: &'a str,
    pause_off_screen: bool,
    debug_overlay: bool,
    hardware_decoder_limit: u32,
    feeds: &'a HashMap<String, FeedConfig>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    displays: Vec<NativeDisplay<'a>>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    panels: HashMap<String, NativeDisplay<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_panel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_fullscreen: Option<String>,
}

#[derive(Serialize)]
struct NativeDisplay<'a> {
    spacing: u32,
    background: &'a str,
    layout: String,
    viewports: &'a [ViewportConfig],
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| wallvision::DEFAULT_CONFIG_PATH.to_string());
    let cfg = Config::load(&path)?;
    let panel_id = std::env::var("WALLVISION_PANEL").unwrap_or_else(|_| cfg.initial_panel());
    if !cfg.panels.contains_key(&panel_id) {
        return Err(format!("panel {panel_id:?} does not exist").into());
    }

    // Keep every feed and every panel in the renderer's immutable startup
    // snapshot. Switching a panel changes only its scene; Source objects and
    // their FFmpeg decoder threads remain alive across that change.
    let feeds = cfg.feeds.clone();
    let panels = cfg
        .panels
        .iter()
        .map(|(id, panel)| {
            Ok((
                id.clone(),
                NativeDisplay {
                    spacing: panel.spacing.unwrap_or(cfg.display.spacing),
                    background: &cfg.display.background,
                    layout: square_layout(panel)?,
                    viewports: &panel.viewports,
                },
            ))
        })
        .collect::<Result<HashMap<_, _>, Box<dyn std::error::Error>>>()?;
    let active_fullscreen = std::env::var("WALLVISION_FULLSCREEN").ok();

    let native_cfg = NativeConfig {
        rotation_interval: cfg.display.rotation_interval,
        spacing: cfg.display.spacing,
        background: &cfg.display.background,
        pause_off_screen: cfg.display.pause_off_screen,
        debug_overlay: cfg.display.debug_overlay,
        hardware_decoder_limit: cfg.display.hardware_decoder_limit,
        feeds: &feeds,
        displays: Vec::new(),
        panels,
        active_panel: Some(panel_id.clone()),
        active_fullscreen: active_fullscreen.clone(),
    };
    let yaml = serde_yaml::to_string(&native_cfg)?;
    eprintln!(
        "wallvision-native: panel={panel_id:?}, fullscreen={active_fullscreen:?}; starting upstream FFmpeg/DRM renderer"
    );
    wallvision::native::run_from_config_text(&yaml).map_err(anyhow::Error::msg)?;
    Ok(())
}

fn square_layout(panel: &PanelConfig) -> Result<String, Box<dyn std::error::Error>> {
    let mut rows = panel.grid();
    if rows.is_empty() || rows.iter().any(Vec::is_empty) {
        return Err("panel layout is empty".into());
    }
    let side = rows.len().max(rows.iter().map(Vec::len).max().unwrap_or(0));
    if side > 8 {
        return Err(format!("panel grid is {side} cells wide/high; maximum supported is 8").into());
    }
    for row in &mut rows {
        row.resize(side, ".".to_string());
    }
    while rows.len() < side {
        rows.push(vec![".".to_string(); side]);
    }
    Ok(rows
        .into_iter()
        .map(|r| r.join(" "))
        .collect::<Vec<_>>()
        .join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wallvision::config::ViewportConfig;

    fn panel(layout: &str) -> PanelConfig {
        PanelConfig {
            name: "test".into(),
            spacing: None,
            layout: layout.into(),
            viewports: Vec::<ViewportConfig>::new(),
        }
    }

    #[test]
    fn square_layout_keeps_single_cell() {
        assert_eq!(square_layout(&panel("a")).unwrap(), "a");
    }

    #[test]
    fn square_layout_keeps_two_by_two() {
        assert_eq!(square_layout(&panel("a b\nc d")).unwrap(), "a b\nc d");
    }

    #[test]
    fn square_layout_pads_two_by_four_to_four_by_four() {
        assert_eq!(
            square_layout(&panel("a b c d\ne f g h")).unwrap(),
            "a b c d\ne f g h\n. . . .\n. . . ."
        );
    }

    #[test]
    fn square_layout_rejects_more_than_eight_cells() {
        let layout = "a b c d e f g h i";
        assert!(square_layout(&panel(layout)).is_err());
    }
}
