// SPDX-License-Identifier: GPL-3.0-or-later
//! Persistent Matter endpoint identity registry.
//!
//! Matter endpoint IDs are part of the commissioned node's externally visible
//! data model. They must not be derived from the current sort order of panel
//! IDs: adding or renaming a panel must never silently change an existing
//! endpoint's identity. Removed panel assignments are retained as tombstones
//! and are not reused automatically.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const AGGREGATOR_ENDPOINT_ID: u16 = 1;
pub const FIRST_PANEL_ENDPOINT_ID: u16 = 2;
pub const LAST_PANEL_ENDPOINT_ID: u16 = 254;
pub const DISPLAY_ENDPOINT_ID: u16 = 255;
const REGISTRY_VERSION: u8 = 1;

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("I/O error for Matter endpoint registry: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid Matter endpoint registry JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported Matter endpoint registry version {0}")]
    UnsupportedVersion(u8),
    #[error("invalid Matter endpoint ID {0}; expected 2..=254")]
    InvalidEndpointId(u16),
    #[error("duplicate Matter endpoint ID {0}")]
    DuplicateEndpointId(u16),
    #[error("panel ID must not be empty")]
    EmptyPanelId,
    #[error("Matter endpoint capacity exceeded: at most 253 panel endpoints")]
    CapacityExceeded,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryDocument {
    version: u8,
    /// Includes removed panels. Retaining these entries prevents endpoint ID
    /// reuse while a controller may still have cached the previous topology.
    assignments: BTreeMap<String, u16>,
}

/// Stable endpoint-ID assignments for one WallVision Matter node.
#[derive(Debug, Clone)]
pub struct PanelEndpointRegistry {
    path: PathBuf,
    assignments: BTreeMap<String, u16>,
}

impl PanelEndpointRegistry {
    /// Load the registry, or create an empty in-memory registry if it does not
    /// exist yet. The file is not written until the first assignment is made.
    pub fn load(path: impl Into<PathBuf>) -> Result<Self, RegistryError> {
        let path = path.into();
        let mut assignments = BTreeMap::new();

        match File::open(&path) {
            Ok(mut file) => {
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)?;
                let document: RegistryDocument = serde_json::from_slice(&bytes)?;
                if document.version != REGISTRY_VERSION {
                    return Err(RegistryError::UnsupportedVersion(document.version));
                }
                let mut used = BTreeSet::new();
                for (panel_id, endpoint_id) in &document.assignments {
                    if panel_id.trim().is_empty() {
                        return Err(RegistryError::EmptyPanelId);
                    }
                    if !(FIRST_PANEL_ENDPOINT_ID..=LAST_PANEL_ENDPOINT_ID).contains(endpoint_id) {
                        return Err(RegistryError::InvalidEndpointId(*endpoint_id));
                    }
                    if !used.insert(*endpoint_id) {
                        return Err(RegistryError::DuplicateEndpointId(*endpoint_id));
                    }
                }
                assignments = document.assignments;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }

        Ok(Self { path, assignments })
    }

    /// Return the stable endpoint ID for a panel, if it has been assigned.
    pub fn endpoint_for(&self, panel_id: &str) -> Option<u16> {
        self.assignments.get(panel_id).copied()
    }

    /// Reconcile configured panels with the persistent registry.
    ///
    /// Existing assignments are preserved. New IDs are allocated from the
    /// lowest free value. Removed panel entries remain reserved as tombstones.
    /// The returned map contains only currently configured panels.
    pub fn reconcile<I, S>(&mut self, panel_ids: I) -> Result<BTreeMap<String, u16>, RegistryError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut configured = BTreeSet::new();
        for panel_id in panel_ids {
            let panel_id = panel_id.into();
            if panel_id.trim().is_empty() {
                return Err(RegistryError::EmptyPanelId);
            }
            configured.insert(panel_id);
        }
        if configured.len() > LAST_PANEL_ENDPOINT_ID as usize {
            return Err(RegistryError::CapacityExceeded);
        }

        let mut used: BTreeSet<u16> = self.assignments.values().copied().collect();
        let mut changed = false;
        for panel_id in &configured {
            if self.assignments.contains_key(panel_id) {
                continue;
            }
            let endpoint_id = (FIRST_PANEL_ENDPOINT_ID..=LAST_PANEL_ENDPOINT_ID)
                .find(|candidate| !used.contains(candidate))
                .ok_or(RegistryError::CapacityExceeded)?;
            used.insert(endpoint_id);
            self.assignments.insert(panel_id.clone(), endpoint_id);
            changed = true;
        }

        if changed {
            self.persist()?;
        }

        Ok(configured
            .into_iter()
            .filter_map(|panel_id| {
                self.assignments
                    .get(&panel_id)
                    .copied()
                    .map(|endpoint_id| (panel_id, endpoint_id))
            })
            .collect())
    }

    fn persist(&self) -> Result<(), RegistryError> {
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;

        let document = RegistryDocument {
            version: REGISTRY_VERSION,
            assignments: self.assignments.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&document)?;
        let temp_path = self
            .path
            .with_extension(format!("json.tmp.{}", std::process::id()));

        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut temp = options.open(&temp_path)?;
        let result = (|| -> Result<(), std::io::Error> {
            temp.write_all(&bytes)?;
            temp.sync_all()?;
            fs::rename(&temp_path, &self.path)?;
            File::open(parent)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        result?;
        Ok(())
    }
}

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn endpoint_ids_survive_reordering_additions_and_restart() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("matter/endpoints.json");
        let mut registry = PanelEndpointRegistry::load(&path).unwrap();

        let first = registry.reconcile(["garage", "house", "yard"]).unwrap();
        assert_eq!(first["garage"], 2);
        assert_eq!(first["house"], 3);
        assert_eq!(first["yard"], 4);

        let second = registry.reconcile(["yard", "new-panel", "garage"]).unwrap();
        assert_eq!(second["garage"], 2);
        assert_eq!(second["yard"], 4);
        assert_eq!(second["new-panel"], 5);
        assert!(!second.contains_key("house"));

        let reloaded = PanelEndpointRegistry::load(&path).unwrap();
        assert_eq!(reloaded.endpoint_for("garage"), Some(2));
        assert_eq!(reloaded.endpoint_for("house"), Some(3));
        assert_eq!(reloaded.endpoint_for("yard"), Some(4));
        assert_eq!(reloaded.endpoint_for("new-panel"), Some(5));
    }

    #[test]
    fn removed_endpoint_ids_are_not_reused() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("endpoints.json");
        let mut registry = PanelEndpointRegistry::load(&path).unwrap();
        registry.reconcile(["old-panel"]).unwrap();
        let current = registry.reconcile(["replacement"]).unwrap();
        assert_eq!(current["replacement"], 3);
    }

    #[test]
    fn invalid_duplicate_ids_are_rejected() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("endpoints.json");
        fs::write(
            &path,
            r#"{"version":1,"assignments":{"garage":2,"yard":2}}"#,
        )
        .unwrap();
        assert!(matches!(
            PanelEndpointRegistry::load(&path),
            Err(RegistryError::DuplicateEndpointId(2))
        ));
    }

    #[test]
    fn display_endpoint_is_outside_panel_range() {
        assert_eq!(AGGREGATOR_ENDPOINT_ID, 1);
        assert_eq!(FIRST_PANEL_ENDPOINT_ID, 2);
        assert_eq!(LAST_PANEL_ENDPOINT_ID, 254);
        assert_eq!(DISPLAY_ENDPOINT_ID, 255);
    }
}
