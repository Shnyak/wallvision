// SPDX-License-Identifier: GPL-3.0-or-later
//! Optional Matter Bridge runtime foundation.
//!
//! The protocol stack is feature-gated so legacy ARMHF installations do not
//! acquire its dependency graph or runtime cost. The Matter service is also
//! disabled by default; enabling the Cargo feature only makes it available.

use std::path::{Path, PathBuf};

use thiserror::Error;

pub const MAX_FABRICS: usize = 5;
pub const MAX_PANEL_ENDPOINTS: usize = 253;
pub const DEFAULT_STORAGE_DIR: &str = "/var/lib/wallvision/matter";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatterRuntimeStatus {
    Disabled,
    Starting,
    Running,
    Failed(String),
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterRuntimeConfig {
    pub storage_dir: PathBuf,
    /// Development credentials are only suitable for Matter test controllers.
    /// A production DAC/PAI/PAA chain must replace them before a stable release.
    pub development_credentials: bool,
}

impl Default for MatterRuntimeConfig {
    fn default() -> Self {
        Self {
            storage_dir: PathBuf::from(DEFAULT_STORAGE_DIR),
            development_credentials: false,
        }
    }
}

#[derive(Debug, Error)]
pub enum MatterRuntimeError {
    #[error("cannot prepare Matter storage directory {path}: {source}")]
    Storage {
        path: String,
        source: std::io::Error,
    },
}

/// Create the Matter state directory with owner-only access.
///
/// Fabric credentials and operational keys are security-sensitive. Keep them
/// separate from the YAML configuration and never place them in the web root.
pub fn prepare_storage_dir(path: impl AsRef<Path>) -> Result<(), MatterRuntimeError> {
    let path = path.as_ref();
    std::fs::create_dir_all(path).map_err(|source| MatterRuntimeError::Storage {
        path: path.display().to_string(),
        source,
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).map_err(
            |source| MatterRuntimeError::Storage {
                path: path.display().to_string(),
                source,
            },
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn default_storage_is_outside_the_web_and_config_roots() {
        let config = MatterRuntimeConfig::default();
        assert_eq!(config.storage_dir, PathBuf::from(DEFAULT_STORAGE_DIR));
        assert!(!config.development_credentials);
    }

    #[test]
    fn storage_directory_is_private() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("matter-state");
        prepare_storage_dir(&path).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
    }

    #[test]
    fn bridge_capacity_matches_reserved_endpoint_layout() {
        assert_eq!(MAX_PANEL_ENDPOINTS, 253);
        assert!(MAX_PANEL_ENDPOINTS + 3 <= u16::MAX as usize);
        assert!(MAX_FABRICS >= 5);
    }
}
