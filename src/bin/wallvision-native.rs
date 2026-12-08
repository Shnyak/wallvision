//! Hardware renderer using the upstream FFmpeg + DRM/KMS pipeline.
//! Adapts the fork's panels schema and optionally displays one camera fullscreen.

use serde::Serialize;
use std::collections::HashMap;
use wallvision::config::{Config, DecoderPreference, FeedConfig, PanelConfig, ViewportConfig};

#[derive(Serialize)]
struct NativeConfig<'a> {
    rotation_interval: u64,
    spacing: u32,
    background: &'a str,
    pause_off_screen: bool,
    debug_overlay: bool,
    hardware_decoder_limit: u32,
    feeds: HashMap<String, NativeFeed<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    displays: Vec<NativeDisplay<'a>>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    panels: HashMap<String, NativeDisplay<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_panel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_fullscreen: Option<String>,
}

/// Feed fields understood by the upstream renderer. WallVision's `name` is
/// presentation metadata for the Web Manager and must not cross this boundary.
#[derive(Serialize)]
struct NativeFeed<'a> {
    url: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    fullscreen_url: Option<&'a str>,
    decoder: DecoderPreference,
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
    let feeds = native_feeds(&cfg.feeds);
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
        feeds,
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

fn native_feeds<'a>(feeds: &'a HashMap<String, FeedConfig>) -> HashMap<String, NativeFeed<'a>> {
    feeds
        .iter()
        .map(|(id, feed)| {
            (
                id.clone(),
                NativeFeed {
                    url: &feed.url,
                    fullscreen_url: feed.fullscreen_url.as_deref(),
                    decoder: feed.decoder,
                },
            )
        })
        .collect()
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

    #[test]
    fn named_camera_feed_is_adapted_to_the_native_renderer_schema() {
        const FEED_ID: &str = "nvr_172_20_23_145_ch1_sub";
        let source = format!(
            r#"
feeds:
  {FEED_ID}:
    name: "NVR channel 1 sub"
    url: rtsp://192.0.2.145/live_sub
    fullscreen_url: rtsp://192.0.2.145/live_main
    decoder: hardware
panels:
  home:
    name: "Дом"
    layout: {FEED_ID}
    viewports:
      - slot: {FEED_ID}
        feeds: [{FEED_ID}]
defaults:
  panel: home
"#
        );

        let config = Config::from_yaml(&source).expect("valid named camera config");
        assert_eq!(config.feeds[FEED_ID].name, "NVR channel 1 sub");
        let upstream_shape = serde_yaml::to_value(&config.feeds).unwrap();
        assert_eq!(
            upstream_shape[FEED_ID]["name"].as_str(),
            Some("NVR channel 1 sub")
        );

        let serialized = serde_yaml::to_value(native_feeds(&config.feeds)).unwrap();
        let native_feed = &serialized[FEED_ID];
        let mapping = native_feed.as_mapping().expect("feed is a mapping");
        let mut keys = mapping
            .keys()
            .map(|key| key.as_str().unwrap().to_string())
            .collect::<Vec<_>>();
        keys.sort();
        assert_eq!(
            keys,
            vec![
                "decoder".to_string(),
                "fullscreen_url".to_string(),
                "url".to_string(),
            ]
        );
        assert_eq!(
            native_feed["url"].as_str(),
            Some("rtsp://192.0.2.145/live_sub")
        );
        assert_eq!(
            native_feed["fullscreen_url"].as_str(),
            Some("rtsp://192.0.2.145/live_main")
        );
        assert_eq!(native_feed["decoder"].as_str(), Some("hardware"));
    }
}
