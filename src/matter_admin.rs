// SPDX-License-Identifier: GPL-3.0-or-later
//! Persistent local Matter administrator for Enhanced Commissioning and Fabric management.
use std::fmt::Display;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, Context};
use matter_controller::{
    AttestationTrust, FabricConfig, FileStore, MatterController, MatterTime, OpenWindowOpts,
};
use serde::Serialize;
use tokio::sync::{Mutex, RwLock};

use crate::matter_runtime::{prepare_storage_dir, MatterOnboardingData, MatterRuntimeControl};

const LOCAL_ADMIN_LABEL: &str = "WallVision local administrator";
const LOCAL_ADMIN_FABRIC_ID: u64 = 1;
const LOCAL_ADMIN_RCAC_ID: u64 = 1;
const LOCAL_ADMIN_NODE_ID: u64 = 1;
const COMMISSIONING_TIMEOUT_SECS: u16 = 300;
const COMMISSIONING_OPERATION_TIMEOUT: Duration = Duration::from_secs(90);
const CASE_OPERATION_TIMEOUT: Duration = Duration::from_secs(15);

async fn case_request<T, E>(
    timeout: Duration,
    operation: &'static str,
    future: impl Future<Output = Result<T, E>>,
) -> Result<T, String>
where
    E: Display,
{
    match tokio::time::timeout(timeout, future).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(format!("{operation} failed: {error}")),
        Err(_) => Err(format!("{operation} timed out after {timeout:?}")),
    }
}
const DEVELOPMENT_VENDOR_ID: u16 = 0xFFF1;
const DEVELOPMENT_PRODUCT_ID: u16 = 0x8000;

fn may_bootstrap_local_admin(device_has_fabrics: bool, local_admin_node_exists: bool) -> bool {
    !device_has_fabrics || local_admin_node_exists
}

fn select_local_admin_fabric(fabric_ids: impl IntoIterator<Item = u64>) -> anyhow::Result<u64> {
    fabric_ids
        .into_iter()
        .find(|fabric_id| *fabric_id == LOCAL_ADMIN_FABRIC_ID)
        .ok_or_else(|| {
            anyhow!(
                "persistent Matter controller store is missing the WallVision administrator Fabric"
            )
        })
}

fn is_live_local_admin_node(
    candidate_node_id: u64,
    local_fabric_id: u64,
    device_fabrics: impl IntoIterator<Item = (u64, u64)>,
) -> bool {
    device_fabrics
        .into_iter()
        .any(|(fabric_id, node_id)| fabric_id == local_fabric_id && node_id == candidate_node_id)
}

fn removable_fabric_id(target_fabric_id: Option<u64>, local_fabric_id: u64) -> Result<u64, String> {
    match target_fabric_id {
        None => Err("the requested Matter Fabric index does not exist on this device".into()),
        Some(fabric_id) if fabric_id == local_fabric_id => Err(
            "The WallVision administrator Fabric is protected and cannot be removed here".into(),
        ),
        Some(fabric_id) => Ok(fabric_id),
    }
}

#[derive(Clone)]
pub struct MatterAdminRuntime {
    controller: MatterController,
    control: MatterRuntimeControl,
    node_id: Arc<RwLock<u64>>,
    fabric_id: u64,
    operation_lock: Arc<Mutex<()>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MatterFabricSummary {
    pub fabric_index: u8,
    pub fabric_id: u64,
    pub node_id: u64,
    pub vendor_id: u16,
    pub label: String,
    pub is_local_admin: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MatterAdminWindowStatus {
    pub status: String,
    pub admin_fabric_index: Option<u8>,
    pub admin_vendor_id: Option<u16>,
}

impl MatterAdminRuntime {
    pub async fn start(
        storage_dir: impl AsRef<Path>,
        control: MatterRuntimeControl,
    ) -> anyhow::Result<Self> {
        let controller_dir = storage_dir.as_ref().join("controller");
        prepare_storage_dir(&controller_dir).context("preparing Matter controller storage")?;
        let store_path = controller_dir.join("controller-state.bin");
        let controller = MatterController::builder(Arc::new(FileStore::new(store_path)))
            .attestation_trust(AttestationTrust::example_device_roots())
            .build()
            .await
            .context("starting persistent Matter administrator controller")?;

        let mut controller_fabrics = controller.fabrics().await?;
        let device_has_fabrics = control
            .has_fabrics()
            .await
            .map_err(|error| anyhow!("reading the bridge Fabric state: {error}"))?;
        if controller_fabrics.is_empty() && device_has_fabrics {
            return Err(anyhow!("WallVision already has a Fabric owned by another commissioner; refusing to overwrite or silently adopt it. A deliberate device factory reset is required before local-admin bootstrap."));
        }
        if controller_fabrics.is_empty() {
            let now_unix = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .context("system clock is before the Unix epoch")?
                .as_secs();
            controller
                .create_fabric(FabricConfig::new(
                    LOCAL_ADMIN_FABRIC_ID,
                    LOCAL_ADMIN_RCAC_ID,
                    LOCAL_ADMIN_NODE_ID,
                    (
                        MatterTime::from_unix_secs(now_unix.saturating_sub(3600)),
                        MatterTime::NO_EXPIRY,
                    ),
                ))
                .await
                .context("creating the persistent WallVision administrator Fabric")?;
            controller_fabrics = controller.fabrics().await?;
        }
        let local_fabric_id =
            select_local_admin_fabric(controller_fabrics.iter().map(|fabric| fabric.fabric_id))?;

        // A reset/recommission can leave an obsolete controller node record if
        // cleanup was interrupted. Do not select the first node for this
        // Fabric: verify that its operational node ID is still present in the
        // bridge's live Fabric table. This also makes startup recoverable after
        // a successful recommission followed by a failed stale-record cleanup.
        let nodes = controller.nodes().await?;
        let existing_node_id = if device_has_fabrics {
            let mut matching_node_id = None;
            for candidate in nodes.iter().filter(|n| n.fabric_id == local_fabric_id) {
                if let Ok(device_fabrics) = case_request(
                    CASE_OPERATION_TIMEOUT,
                    "reading the device Fabric table during local-admin recovery",
                    controller.node(candidate.node_id).list_fabrics(),
                )
                .await
                {
                    if is_live_local_admin_node(
                        candidate.node_id,
                        local_fabric_id,
                        device_fabrics
                            .iter()
                            .map(|fabric| (fabric.fabric_id, fabric.node_id)),
                    ) {
                        matching_node_id = Some(candidate.node_id);
                        break;
                    }
                }
            }
            matching_node_id
        } else {
            nodes
                .iter()
                .find(|n| n.fabric_id == local_fabric_id)
                .map(|n| n.node_id)
        };
        let existing_local_node = nodes
            .into_iter()
            .find(|node| Some(node.node_id) == existing_node_id);
        if !may_bootstrap_local_admin(device_has_fabrics, existing_local_node.is_some()) {
            return Err(anyhow!("WallVision has device-side Fabric entries that are not managed by the persistent local administrator; refusing to replace them."));
        }
        let node = if device_has_fabrics {
            existing_local_node.ok_or_else(|| {
                anyhow!("WallVision has device-side Fabric entries but no verified local administrator node")
            })?
        } else {
            if let Some(stale_node) = existing_local_node {
                controller.forget_node(stale_node.node_id).await.context(
                    "discarding stale local node state after a device-side factory reset",
                )?;
            }
            commission_local_bridge(&controller, &control).await?
        };
        let device_fabrics = case_request(
            CASE_OPERATION_TIMEOUT,
            "reading the WallVision device Fabric table over CASE",
            controller.node(node.node_id).list_fabrics(),
        )
        .await
        .map_err(anyhow::Error::msg)?;
        if !device_fabrics
            .iter()
            .any(|f| f.fabric_id == local_fabric_id)
        {
            return Err(anyhow!("the persisted WallVision administrator Fabric is not present on the bridge; use the explicit Matter Fabric reset workflow"));
        }
        Ok(Self {
            controller,
            control,
            node_id: Arc::new(RwLock::new(node.node_id)),
            fabric_id: local_fabric_id,
            operation_lock: Arc::new(Mutex::new(())),
        })
    }

    pub async fn node_id(&self) -> u64 {
        *self.node_id.read().await
    }

    pub async fn window_status(&self) -> Result<MatterAdminWindowStatus, String> {
        let _guard = self.operation_lock.lock().await;
        let status = case_request(
            CASE_OPERATION_TIMEOUT,
            "reading Matter commissioning-window status",
            self.controller
                .node(self.node_id().await)
                .commissioning_window_status(),
        )
        .await?;
        Ok(MatterAdminWindowStatus {
            status: format!("{:?}", status.status),
            admin_fabric_index: status.admin_fabric_index,
            admin_vendor_id: status.admin_vendor_id,
        })
    }

    pub async fn list_fabrics(&self) -> Result<Vec<MatterFabricSummary>, String> {
        let _guard = self.operation_lock.lock().await;
        let fabrics = case_request(
            CASE_OPERATION_TIMEOUT,
            "reading the Matter Fabric table",
            self.controller.node(self.node_id().await).list_fabrics(),
        )
        .await?;
        Ok(fabrics
            .into_iter()
            .map(|f| MatterFabricSummary {
                fabric_index: f.fabric_index,
                fabric_id: f.fabric_id,
                node_id: f.node_id,
                vendor_id: f.vendor_id,
                label: f.label,
                is_local_admin: f.fabric_id == self.fabric_id,
            })
            .collect())
    }

    pub async fn open_enhanced_commissioning_window(
        &self,
        timeout_secs: u16,
    ) -> Result<MatterOnboardingData, String> {
        let _guard = self.operation_lock.lock().await;
        let node = self.controller.node(self.node_id().await);
        case_request(
            CASE_OPERATION_TIMEOUT,
            "revoking the previous Matter commissioning window",
            node.revoke_commissioning(),
        )
        .await?;
        let mut options = OpenWindowOpts::default();
        options.timeout_s = timeout_secs;
        options.vendor_id = Some(DEVELOPMENT_VENDOR_ID);
        options.product_id = Some(DEVELOPMENT_PRODUCT_ID);
        let window = case_request(
            CASE_OPERATION_TIMEOUT,
            "opening the enhanced Matter commissioning window",
            node.open_commissioning_window(options),
        )
        .await?;
        Ok(MatterOnboardingData {
            manual_code: window.manual_code,
            qr_payload: window.qr_code.unwrap_or_default(),
        })
    }

    pub async fn revoke_commissioning(&self) -> Result<(), String> {
        let _guard = self.operation_lock.lock().await;
        case_request(
            CASE_OPERATION_TIMEOUT,
            "revoking the Matter commissioning window",
            self.controller
                .node(self.node_id().await)
                .revoke_commissioning(),
        )
        .await
    }

    pub async fn remove_fabric(&self, fabric_index: u8) -> Result<(), String> {
        let _guard = self.operation_lock.lock().await;
        let node = self.controller.node(self.node_id().await);
        let fabrics = case_request(
            CASE_OPERATION_TIMEOUT,
            "reading the Matter Fabric table before removal",
            node.list_fabrics(),
        )
        .await?;
        let target_fabric_id = fabrics
            .iter()
            .find(|fabric| fabric.fabric_index == fabric_index)
            .map(|fabric| fabric.fabric_id);
        removable_fabric_id(target_fabric_id, self.fabric_id)?;
        case_request(
            CASE_OPERATION_TIMEOUT,
            "removing the requested Matter Fabric",
            node.remove_fabric(fabric_index),
        )
        .await
    }

    pub async fn reset_all_fabrics(&self) -> Result<(), String> {
        let _guard = self.operation_lock.lock().await;
        let old_node_id = self.node_id().await;
        case_request(
            CASE_OPERATION_TIMEOUT,
            "revoking Matter commissioning before Fabric reset",
            self.controller.node(old_node_id).revoke_commissioning(),
        )
        .await?;
        let onboarding = case_request(
            CASE_OPERATION_TIMEOUT,
            "factory-resetting the Matter bridge",
            self.control.factory_reset(),
        )
        .await?;
        // Keep the old controller-side node record until recommissioning has
        // succeeded. The device has already been factory-reset, so the old
        // CASE session cannot be used; retaining the record lets startup
        // recognize and recover this interrupted reset if commissioning fails.
        let info = commission_with_onboarding(&self.controller, &self.control, onboarding)
            .await
            .map_err(|e| e.to_string())?;
        if info.fabric_id != self.fabric_id {
            return Err(
                "Matter reset restored the bridge on an unexpected administrator Fabric".into(),
            );
        }
        // Switch the live runtime to the newly commissioned node before
        // attempting stale-record cleanup. If cleanup fails, the operation
        // reports the persistence issue but subsequent requests still use the
        // valid CASE session established by recommissioning.
        *self.node_id.write().await = info.node_id;
        if info.node_id != old_node_id {
            self.controller
                .forget_node(old_node_id)
                .await
                .map_err(|e| {
                    format!(
                        "recommissioning succeeded and the live node was updated, but stale controller node cleanup failed: {e}"
                    )
                })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        is_live_local_admin_node, may_bootstrap_local_admin, removable_fabric_id,
        select_local_admin_fabric, LOCAL_ADMIN_FABRIC_ID,
    };

    #[tokio::test]
    async fn case_requests_fail_with_a_bounded_timeout() {
        let result = super::case_request(
            std::time::Duration::from_millis(1),
            "simulated CASE request",
            async {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                Ok::<(), &'static str>(())
            },
        )
        .await;
        assert_eq!(
            result.unwrap_err(),
            "simulated CASE request timed out after 1ms"
        );
    }

    #[tokio::test]
    async fn case_requests_preserve_remote_errors() {
        let result = super::case_request(
            std::time::Duration::from_secs(1),
            "simulated CASE request",
            async { Err::<(), _>("peer unavailable") },
        )
        .await;
        assert_eq!(
            result.unwrap_err(),
            "simulated CASE request failed: peer unavailable"
        );
    }

    #[test]
    fn does_not_overwrite_an_existing_foreign_device_fabric() {
        assert!(!may_bootstrap_local_admin(true, false));
        assert!(may_bootstrap_local_admin(true, true));
        assert!(may_bootstrap_local_admin(false, false));
    }

    #[test]
    fn selects_the_wallvision_fabric_independent_of_store_order() {
        assert_eq!(
            select_local_admin_fabric([42, LOCAL_ADMIN_FABRIC_ID, 77]).unwrap(),
            LOCAL_ADMIN_FABRIC_ID
        );
    }

    #[test]
    fn refuses_a_controller_store_without_the_wallvision_fabric() {
        assert!(select_local_admin_fabric([42, 77]).is_err());
    }

    #[test]
    fn live_local_node_requires_matching_fabric_and_node_ids() {
        assert!(is_live_local_admin_node(
            7,
            LOCAL_ADMIN_FABRIC_ID,
            [(LOCAL_ADMIN_FABRIC_ID, 7), (42, 9)],
        ));
    }

    #[test]
    fn stale_node_record_does_not_match_device_fabric_table() {
        assert!(!is_live_local_admin_node(
            7,
            LOCAL_ADMIN_FABRIC_ID,
            [(LOCAL_ADMIN_FABRIC_ID, 8)],
        ));
    }

    #[test]
    fn foreign_fabric_does_not_validate_local_admin_node() {
        assert!(!is_live_local_admin_node(
            7,
            LOCAL_ADMIN_FABRIC_ID,
            [(42, 7)],
        ));
    }

    #[test]
    fn refuses_to_remove_a_missing_or_local_fabric() {
        assert!(removable_fabric_id(None, LOCAL_ADMIN_FABRIC_ID).is_err());
        assert!(removable_fabric_id(Some(LOCAL_ADMIN_FABRIC_ID), LOCAL_ADMIN_FABRIC_ID).is_err());
    }

    #[test]
    fn allows_removing_a_non_local_fabric() {
        assert_eq!(
            removable_fabric_id(Some(42), LOCAL_ADMIN_FABRIC_ID).unwrap(),
            42
        );
    }
}

async fn commission_local_bridge(
    controller: &MatterController,
    control: &MatterRuntimeControl,
) -> anyhow::Result<matter_controller::NodeInfo> {
    let onboarding = case_request(
        CASE_OPERATION_TIMEOUT,
        "opening the initial Basic Commissioning window",
        control.open_commissioning_window(COMMISSIONING_TIMEOUT_SECS),
    )
    .await
    .map_err(anyhow::Error::msg)?;
    commission_with_onboarding(controller, control, onboarding).await
}

async fn commission_with_onboarding(
    controller: &MatterController,
    control: &MatterRuntimeControl,
    onboarding: MatterOnboardingData,
) -> anyhow::Result<matter_controller::NodeInfo> {
    let commissioned = tokio::time::timeout(
        COMMISSIONING_OPERATION_TIMEOUT,
        controller.commission(&onboarding.manual_code, Some(LOCAL_ADMIN_LABEL.to_string())),
    )
    .await;
    let close_result = case_request(
        CASE_OPERATION_TIMEOUT,
        "closing the Basic Commissioning window",
        control.close_commissioning_window(),
    )
    .await;
    let info = match commissioned {
        Ok(Ok(info)) => info,
        Ok(Err(e)) => {
            let _ = close_result;
            return Err(anyhow!(
                "commissioning WallVision onto its local administrator Fabric: {e}"
            ));
        }
        Err(_) => {
            let _ = close_result;
            return Err(anyhow!(
                "timed out while commissioning WallVision onto its local administrator Fabric"
            ));
        }
    };
    close_result.map_err(|e| anyhow!("closing the initial Basic Commissioning window: {e}"))?;
    Ok(info)
}
