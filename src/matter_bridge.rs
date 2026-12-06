// SPDX-License-Identifier: GPL-3.0-or-later
//! Controller-independent command adapter for the optional Matter Bridge.
//!
//! This module deliberately contains no Matter protocol implementation. It is
//! the narrow boundary between Matter cluster handlers and WallVision Core.
//! The future protocol/runtime layer must be feature-gated separately and
//! call only these typed operations; it must never proxy arbitrary HTTP or
//! shell input.

use thiserror::Error;

use crate::http_api::state::{AppState, WallCommand};

/// Reserved endpoint ID for the physical display power control.
pub const AGGREGATOR_ENDPOINT_ID: u16 = 1;
/// Endpoint IDs 2..=254 are reserved for configured panels.
pub const FIRST_PANEL_ENDPOINT_ID: u16 = 2;
pub const LAST_PANEL_ENDPOINT_ID: u16 = 254;
pub const DISPLAY_ENDPOINT_ID: u16 = 255;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelEndpoint {
    pub endpoint_id: u16,
    pub panel_id: String,
    pub label: String,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeSnapshot {
    pub active_panel: String,
    pub display_on: bool,
    pub panels: Vec<PanelEndpoint>,
}

#[derive(Debug, Error)]
pub enum BridgeError {
    #[error("panel endpoint capacity exceeded: maximum 253 panels")]
    TooManyPanels,
    #[error("panel {0:?} does not exist")]
    UnknownPanel(String),
    #[error("WallVision panel operation failed: {0}")]
    PanelOperation(String),
    #[error("WallVision display operation failed: {0}")]
    DisplayOperation(String),
    #[error("the active panel cannot be disabled; activate another panel first")]
    ActivePanelCannotBeDisabled,
    #[error("WallVision command dispatcher is unavailable")]
    DispatcherUnavailable,
    #[error("Matter endpoint registry failed: {0}")]
    EndpointRegistry(String),
}

/// Typed command surface consumed by Matter cluster handlers.
///
/// The protocol layer uses snapshot_with_registry so endpoint identities
/// remain stable across panel edits, restarts and controller rediscovery.
#[derive(Clone)]
pub struct MatterCoreAdapter {
    state: AppState,
}

impl MatterCoreAdapter {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }

    /// Return a consistent-enough snapshot for Matter attribute reads.
    pub async fn snapshot(&self) -> Result<BridgeSnapshot, BridgeError> {
        let active_panel = self.state.manager.active_id().await;
        let display_on = !self.state.wall_state.read().await.paused;
        let configured = self.state.manager.list().await;
        if configured.len() > LAST_PANEL_ENDPOINT_ID as usize {
            return Err(BridgeError::TooManyPanels);
        }

        let panels = configured
            .into_iter()
            .enumerate()
            .map(|(index, (panel_id, panel))| PanelEndpoint {
                endpoint_id: FIRST_PANEL_ENDPOINT_ID + index as u16,
                label: panel.name,
                active: panel_id == active_panel,
                panel_id,
            })
            .collect();

        Ok(BridgeSnapshot {
            active_panel,
            display_on,
            panels,
        })
    }

    /// Return a snapshot using persistent Matter endpoint identities.
    ///
    /// The caller owns the registry for the lifetime of the Matter runtime.
    /// Registry writes happen only when a new panel is first published.
    pub async fn snapshot_with_registry(
        &self,
        registry: &mut crate::matter_endpoint_registry::PanelEndpointRegistry,
    ) -> Result<BridgeSnapshot, BridgeError> {
        let active_panel = self.state.manager.active_id().await;
        let display_on = !self.state.wall_state.read().await.paused;
        let configured = self.state.manager.list().await;
        if configured.len() > LAST_PANEL_ENDPOINT_ID as usize {
            return Err(BridgeError::TooManyPanels);
        }

        let endpoint_ids = registry
            .reconcile(configured.iter().map(|(panel_id, _)| panel_id.clone()))
            .map_err(|error| BridgeError::EndpointRegistry(error.to_string()))?;

        let panels = configured
            .into_iter()
            .map(|(panel_id, panel)| PanelEndpoint {
                endpoint_id: endpoint_ids[&panel_id],
                label: panel.name,
                active: panel_id == active_panel,
                panel_id,
            })
            .collect();

        Ok(BridgeSnapshot {
            active_panel,
            display_on,
            panels,
        })
    }

    /// Select a configured panel through the existing Core manager.
    pub async fn select_panel(&self, panel_id: &str) -> Result<(), BridgeError> {
        self.state
            .manager
            .get_panel(panel_id)
            .await
            .map_err(|_| BridgeError::UnknownPanel(panel_id.to_owned()))?;

        self.state
            .manager
            .switch_to(panel_id)
            .await
            .map_err(|error| BridgeError::PanelOperation(error.to_string()))?;

        *self.state.active_panel.write().await = panel_id.to_owned();
        self.state
            .command_tx
            .send(WallCommand::SwitchPanel(panel_id.to_owned()))
            .await
            .map_err(|_| BridgeError::DispatcherUnavailable)
    }

    /// Map an On/Off-style panel endpoint to exclusive panel selection.
    ///
    /// Turning an endpoint on selects that panel. Turning an inactive endpoint
    /// off is already satisfied. The currently active panel cannot be turned
    /// off by itself because WallVision always keeps one panel selected.
    pub async fn set_panel_active(&self, panel_id: &str, on: bool) -> Result<(), BridgeError> {
        self.state
            .manager
            .get_panel(panel_id)
            .await
            .map_err(|_| BridgeError::UnknownPanel(panel_id.to_owned()))?;

        if on {
            return self.select_panel(panel_id).await;
        }

        let active_panel = self.state.manager.active_id().await;
        ensure_panel_can_be_disabled(panel_id, &active_panel)
    }

    /// Control the physical display without changing the selected panel.
    pub async fn set_display_power(&self, on: bool) -> Result<(), BridgeError> {
        self.state
            .persist_screen_state(on)
            .await
            .map_err(|error| BridgeError::DisplayOperation(error.to_string()))?;

        if on {
            self.state
                .manager
                .resume()
                .await
                .map_err(|error| BridgeError::DisplayOperation(error.to_string()))?;
            self.state
                .command_tx
                .send(WallCommand::Resume)
                .await
                .map_err(|_| BridgeError::DispatcherUnavailable)
        } else {
            self.state
                .manager
                .pause()
                .await
                .map_err(|error| BridgeError::DisplayOperation(error.to_string()))?;
            self.state
                .command_tx
                .send(WallCommand::Pause)
                .await
                .map_err(|_| BridgeError::DispatcherUnavailable)
        }
    }
}

fn ensure_panel_can_be_disabled(panel_id: &str, active_panel: &str) -> Result<(), BridgeError> {
    if panel_id == active_panel {
        Err(BridgeError::ActivePanelCannotBeDisabled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_panel_cannot_be_disabled_without_selecting_a_replacement() {
        assert!(matches!(
            ensure_panel_can_be_disabled("yard", "yard"),
            Err(BridgeError::ActivePanelCannotBeDisabled)
        ));
        assert!(ensure_panel_can_be_disabled("garage", "yard").is_ok());
    }

    #[test]
    fn endpoint_id_ranges_do_not_overlap() {
        assert_eq!(AGGREGATOR_ENDPOINT_ID, 1);
        assert_eq!(FIRST_PANEL_ENDPOINT_ID, 2);
        assert_eq!(LAST_PANEL_ENDPOINT_ID, 254);
        assert_eq!(DISPLAY_ENDPOINT_ID, 255);
        assert!(LAST_PANEL_ENDPOINT_ID < DISPLAY_ENDPOINT_ID);
    }

    #[test]
    fn panel_endpoint_ids_are_stable_for_sorted_input() {
        let mut ids = vec!["yard", "garage", "house"];
        ids.sort();
        let endpoints: Vec<(u16, &str)> = ids
            .iter()
            .enumerate()
            .map(|(index, id)| (FIRST_PANEL_ENDPOINT_ID + index as u16, *id))
            .collect();

        assert_eq!(endpoints, vec![(2, "garage"), (3, "house"), (4, "yard")]);
    }
}
