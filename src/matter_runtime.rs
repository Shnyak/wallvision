// SPDX-License-Identifier: GPL-3.0-or-later
//! Optional Matter Bridge runtime.
//!
//! The protocol stack is feature-gated and starts only when explicitly enabled.
//! This first runtime profile uses rs-matter's development attestation
//! credentials; it is intended for lab/test commissioners, not production
//! ecosystems. Production DAC/PAI/PAA credentials are a separate release gate.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{bail, Context};
use futures::future::{select, try_join_all, Either};
use futures::pin_mut;
use rand::Rng;
use rs_matter::crypto::{default_crypto, Crypto};
use rs_matter::dm::clusters::app::on_off::{
    self, EffectVariantEnum, NoLevelControl, OnOffHooks, OutOfBandMessage,
};
use rs_matter::dm::clusters::decl::bridged_device_basic_information::{self, KeepActiveRequest};
use rs_matter::dm::clusters::desc::{self, ClusterHandler as _};
use rs_matter::dm::clusters::gen_diag::{NetifDiag, NetifInfo};
use rs_matter::dm::devices::test::{
    DAC_PRIVKEY, TEST_BASIC_COMM, TEST_DEV_ATT, TEST_DEV_COMM, TEST_DEV_DET,
};
use rs_matter::dm::devices::{DEV_TYPE_AGGREGATOR, DEV_TYPE_BRIDGED_NODE};
use rs_matter::dm::endpoints::ROOT_ENDPOINT_ID;
use rs_matter::dm::networks::{eth::EthNetwork, NetChangeNotif, SysNetifs};
use rs_matter::dm::{
    Async, Cluster, DataModel, Dataver, DeviceType, DynamicNode, EmptyHandler, Endpoint, Handler,
    HandlerContext, InvokeContext, InvokeReply, LifecycleOp, MatchContext, Metadata, Node,
    NonBlockingHandler, ReadContext, ReadReply, WriteContext,
};
use rs_matter::error::{Error, ErrorCode};
use rs_matter::pairing::qr::{no_optional_data, CommFlowType, QrPayload};
use rs_matter::pairing::DiscoveryCapabilities;
use rs_matter::persist::{DirKvBlobStore, VENDOR_KEYS_START};
use rs_matter::stack::eth::PreexistingEthernet;
use rs_matter::stack::net::std::StdNetStack;
use rs_matter::stack::MatterStack;
use rs_matter::tlv::{TLVBuilderParent, Utf8StrBuilder};
use rs_matter::transport::network::mdns::builtin::BuiltinMdns;
use rs_matter::utils::init::InitMaybeUninit;
use rs_matter::utils::sync::MaybeSend;
use rs_matter::{clusters, devices, root_endpoint, with};
use static_cell::StaticCell;
use tokio::sync::{mpsc, oneshot, watch};
use tracing::{error, warn};

use crate::http_api::state::AppState;
use crate::matter_bridge::{
    BridgeSnapshot, MatterCoreAdapter, AGGREGATOR_ENDPOINT_ID, DISPLAY_ENDPOINT_ID,
    FIRST_PANEL_ENDPOINT_ID,
};
use crate::matter_endpoint_registry::PanelEndpointRegistry;

pub const MAX_FABRICS: usize = 5;
pub const MAX_PANEL_ENDPOINTS: usize = 253;
pub const DEFAULT_STORAGE_DIR: &str = "/var/lib/wallvision/matter";

/// Build development-only onboarding values from rs-matter's test credentials.
///
/// These values must only be returned while a commissioning window is open.
/// The embedded test passcode and attestation credentials are not production
/// credentials and must never be logged.
fn development_onboarding_data() -> anyhow::Result<(String, String)> {
    let manual_code = TEST_BASIC_COMM.compute_pretty_pairing_code().to_string();
    let payload = QrPayload::new(
        DiscoveryCapabilities::IP,
        CommFlowType::Standard,
        TEST_BASIC_COMM,
        0xfff1,
        0x8001,
        "WallVision",
        no_optional_data,
    );
    let mut buffer = [0_u8; 128];
    let (qr_code, _) = payload
        .as_str(&mut buffer)
        .context("encoding Matter development onboarding QR payload")?;

    Ok((manual_code, qr_code.to_owned()))
}
const BUMP_SIZE: usize = 32 * 1024;
const MAX_ENDPOINTS: usize = 256;

// Vendor-specific development device types under the rs-matter test VID
// (0xFFF1). Replace them with assigned product device types and a registered
// VID/PID before enabling production attestation credentials.
const DEV_TYPE_WALLVISION_PANEL: DeviceType = DeviceType {
    dtype: 0x8001,
    drev: 1,
};
const DEV_TYPE_WALLVISION_DISPLAY: DeviceType = DeviceType {
    dtype: 0x8002,
    drev: 1,
};

static MATTER_STACK: StaticCell<MatterStack<BUMP_SIZE, EthNetwork>> = StaticCell::new();
const ROOT_ENDPOINT: Endpoint<'static> = root_endpoint!(eth);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatterRuntimeStatus {
    Disabled,
    Starting,
    Running,
    RestartRequired,
    Failed(String),
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterRuntimeConfig {
    pub storage_dir: PathBuf,
    /// Network interface used for Matter transport and mDNS. None selects the
    /// interface carrying the lowest-metric IPv4 default route.
    pub network_interface: Option<String>,
    /// Development credentials are only suitable for Matter test controllers.
    /// A production DAC/PAI/PAA chain must replace them before a stable release.
    pub development_credentials: bool,
}

impl Default for MatterRuntimeConfig {
    fn default() -> Self {
        Self {
            storage_dir: PathBuf::from(DEFAULT_STORAGE_DIR),
            network_interface: None,
            development_credentials: false,
        }
    }
}

#[derive(Debug, thiserror::Error)]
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

#[derive(Debug, Clone)]
enum BridgeTarget {
    Panel(String),
    Display,
}

#[derive(Debug)]
enum MatterCommand {
    PanelState { panel_id: String, on: bool },
    DisplayPower(bool),
}

#[derive(Clone)]
struct PanelHooks {
    target: BridgeTarget,
    commands: mpsc::UnboundedSender<MatterCommand>,
    state: watch::Receiver<bool>,
    ready: Arc<AtomicBool>,
}

impl OnOffHooks for PanelHooks {
    const CLUSTER: Cluster<'static> = on_off::FULL_CLUSTER
        .with_revision(6)
        .with_features(0)
        .with_attrs(with!(required; on_off::AttributeId::OnOff))
        .with_cmds(with!(
            on_off::CommandId::Off | on_off::CommandId::On | on_off::CommandId::Toggle
        ));

    const ON_OFF: bool = false;

    fn set_on_off(&self, on: bool) {
        // OnOffHandler calls this once with its restored value during startup.
        // Ignore that callback until the out-of-band state sync has started.
        if !self.ready.load(Ordering::Acquire) {
            return;
        }

        let command = match &self.target {
            BridgeTarget::Panel(panel_id) => MatterCommand::PanelState {
                panel_id: panel_id.clone(),
                on,
            },
            BridgeTarget::Display => MatterCommand::DisplayPower(on),
        };
        if self.commands.send(command).is_err() {
            warn!("Matter command queue is closed");
        }
    }

    fn handle_off_with_effect(
        &self,
        _effect: EffectVariantEnum,
    ) -> impl Future<Output = ()> + MaybeSend {
        std::future::ready(())
    }

    fn run<F: Fn(OutOfBandMessage) + MaybeSend>(
        &self,
        notify: F,
    ) -> impl Future<Output = ()> + MaybeSend {
        let mut state = self.state.clone();
        let ready = self.ready.clone();
        async move {
            ready.store(true, Ordering::Release);
            notify(OutOfBandMessage::Update(*state.borrow()));
            loop {
                if state.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
                notify(OutOfBandMessage::Update(*state.borrow()));
            }
        }
    }
}

#[derive(Clone, Debug)]
struct BridgedHandler {
    dataver: Dataver,
    unique_id: String,
    label: String,
}

impl BridgedHandler {
    const CLUSTER: Cluster<'static> = bridged_device_basic_information::FULL_CLUSTER
        .with_features(0)
        .with_attrs(with!(
            required;
            bridged_device_basic_information::AttributeId::NodeLabel
        ))
        .with_cmds(with!());

    fn new(dataver: Dataver, unique_id: String, label: String) -> Self {
        Self {
            dataver,
            unique_id,
            label,
        }
    }

    fn adapt(self) -> bridged_device_basic_information::HandlerAdaptor<Self> {
        bridged_device_basic_information::HandlerAdaptor(self)
    }
}

impl bridged_device_basic_information::ClusterHandler for BridgedHandler {
    const CLUSTER: Cluster<'static> = Self::CLUSTER;

    fn dataver(&self) -> u32 {
        self.dataver.get()
    }

    fn dataver_changed(&self) {
        self.dataver.changed();
    }

    fn reachable(&self, _ctx: impl ReadContext) -> Result<bool, Error> {
        Ok(true)
    }

    fn unique_id<P: TLVBuilderParent>(
        &self,
        _ctx: impl ReadContext,
        builder: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        Ok(builder.set(self.unique_id.as_str())?)
    }

    fn node_label<P: TLVBuilderParent>(
        &self,
        _ctx: impl ReadContext,
        builder: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        Ok(builder.set(self.label.as_str())?)
    }

    fn handle_keep_active(
        &self,
        _ctx: impl InvokeContext,
        _request: KeepActiveRequest<'_>,
    ) -> Result<(), Error> {
        Ok(())
    }
}

struct EndpointHandlers {
    desc: desc::HandlerAdaptor<desc::DescHandler<'static>>,
    bridged: bridged_device_basic_information::HandlerAdaptor<BridgedHandler>,
    on_off: on_off::OnOffHandler<'static, PanelHooks, NoLevelControl>,
}

impl EndpointHandlers {
    fn new(
        endpoint_id: u16,
        unique_id: String,
        label: String,
        target: BridgeTarget,
        state: watch::Receiver<bool>,
        commands: mpsc::UnboundedSender<MatterCommand>,
        ready: Arc<AtomicBool>,
        rng: &mut impl Rng,
    ) -> Self {
        let desc = desc::DescHandler::new(Dataver::new_rand(rng)).adapt();
        let bridged = BridgedHandler::new(Dataver::new_rand(rng), unique_id, label).adapt();
        let hooks = PanelHooks {
            target,
            commands,
            state,
            ready,
        };
        let kv_key = VENDOR_KEYS_START + 0x0100 + endpoint_id;
        let on_off = on_off::OnOffHandler::new_standalone(
            Dataver::new_rand(rng),
            endpoint_id,
            kv_key,
            hooks,
        );

        Self {
            desc,
            bridged,
            on_off,
        }
    }
}

struct PanelDispatcher {
    handlers: BTreeMap<u16, EndpointHandlers>,
}

impl Handler for PanelDispatcher {
    fn read(&self, ctx: impl ReadContext, reply: impl ReadReply) -> Result<(), Error> {
        let endpoint_id = ctx.endpt().ok_or(ErrorCode::EndpointNotFound)?;
        let cluster_id = ctx.cluster().ok_or(ErrorCode::ClusterNotFound)?;
        let handler = self
            .handlers
            .get(&endpoint_id)
            .ok_or(ErrorCode::EndpointNotFound)?;

        if cluster_id == desc::DescHandler::CLUSTER.id {
            handler.desc.read(ctx, reply)
        } else if cluster_id == BridgedHandler::CLUSTER.id {
            handler.bridged.read(ctx, reply)
        } else if cluster_id == PanelHooks::CLUSTER.id {
            on_off::HandlerAdaptor(&handler.on_off).read(ctx, reply)
        } else {
            Err(ErrorCode::AttributeNotFound.into())
        }
    }

    fn write(&self, ctx: impl WriteContext) -> Result<(), Error> {
        let endpoint_id = ctx.endpt().ok_or(ErrorCode::EndpointNotFound)?;
        let cluster_id = ctx.cluster().ok_or(ErrorCode::ClusterNotFound)?;
        let handler = self
            .handlers
            .get(&endpoint_id)
            .ok_or(ErrorCode::EndpointNotFound)?;

        if cluster_id == desc::DescHandler::CLUSTER.id {
            handler.desc.write(ctx)
        } else if cluster_id == BridgedHandler::CLUSTER.id {
            handler.bridged.write(ctx)
        } else if cluster_id == PanelHooks::CLUSTER.id {
            on_off::HandlerAdaptor(&handler.on_off).write(ctx)
        } else {
            Err(ErrorCode::AttributeNotFound.into())
        }
    }

    fn invoke(&self, ctx: impl InvokeContext, reply: impl InvokeReply) -> Result<(), Error> {
        let endpoint_id = ctx.endpt().ok_or(ErrorCode::EndpointNotFound)?;
        let cluster_id = ctx.cluster().ok_or(ErrorCode::ClusterNotFound)?;
        let handler = self
            .handlers
            .get(&endpoint_id)
            .ok_or(ErrorCode::EndpointNotFound)?;

        if cluster_id == desc::DescHandler::CLUSTER.id {
            handler.desc.invoke(ctx, reply)
        } else if cluster_id == BridgedHandler::CLUSTER.id {
            handler.bridged.invoke(ctx, reply)
        } else if cluster_id == PanelHooks::CLUSTER.id {
            on_off::HandlerAdaptor(&handler.on_off).invoke(ctx, reply)
        } else {
            Err(ErrorCode::CommandNotFound.into())
        }
    }

    fn bump_dataver(&self, ctx: impl MatchContext) {
        let Some(endpoint_id) = ctx.endpt() else {
            return;
        };
        let Some(cluster_id) = ctx.cluster() else {
            return;
        };
        let Some(handler) = self.handlers.get(&endpoint_id) else {
            return;
        };

        if cluster_id == desc::DescHandler::CLUSTER.id {
            handler.desc.bump_dataver(ctx);
        } else if cluster_id == BridgedHandler::CLUSTER.id {
            handler.bridged.bump_dataver(ctx);
        } else if cluster_id == PanelHooks::CLUSTER.id {
            on_off::HandlerAdaptor(&handler.on_off).bump_dataver(ctx);
        }
    }

    fn lifecycle(&self, ctx: impl HandlerContext, op: LifecycleOp) -> Result<(), Error> {
        for handler in self.handlers.values() {
            handler.desc.lifecycle(&ctx, op)?;
            handler.bridged.lifecycle(&ctx, op)?;
            on_off::HandlerAdaptor(&handler.on_off).lifecycle(&ctx, op)?;
        }
        Ok(())
    }

    fn run(&self, ctx: impl HandlerContext) -> impl Future<Output = Result<(), Error>> + MaybeSend {
        async move {
            let adaptors: Vec<_> = self
                .handlers
                .values()
                .map(|handler| on_off::HandlerAdaptor(&handler.on_off))
                .collect();
            let futures = adaptors.iter().map(|handler| handler.run(&ctx));
            try_join_all(futures).await?;
            Ok(())
        }
    }
}

impl NonBlockingHandler for PanelDispatcher {}

struct MatterMetadata {
    node: DynamicNode<'static, MAX_ENDPOINTS>,
}

impl Metadata for MatterMetadata {
    fn access<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&Node<'_>) -> R,
    {
        f(&self.node.node())
    }
}

#[derive(Clone, Debug)]
struct MatterUplinkNetifs {
    interface: String,
}

impl NetifDiag for MatterUplinkNetifs {
    fn netifs(
        &self,
        callback: &mut dyn FnMut(&NetifInfo) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let interfaces = SysNetifs.get()?;
        let mut found = false;
        for interface in interfaces
            .iter()
            .filter(|interface| interface.name == self.interface)
        {
            found = true;
            callback(&interface.to_netif_info())?;
        }
        if !found {
            return Err(ErrorCode::NoNetworkInterface.into());
        }
        Ok(())
    }
}

impl NetChangeNotif for MatterUplinkNetifs {
    fn wait_changed(&self) -> impl Future<Output = ()> + MaybeSend {
        SysNetifs.wait_changed()
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MatterOnboardingData {
    pub manual_code: String,
    pub qr_payload: String,
}

enum MatterControlCommand {
    Open {
        timeout_secs: u16,
        reply: oneshot::Sender<Result<MatterOnboardingData, String>>,
    },
    Close {
        reply: oneshot::Sender<Result<bool, String>>,
    },
    FactoryReset {
        reply: oneshot::Sender<Result<MatterOnboardingData, String>>,
    },
    HasFabrics {
        reply: oneshot::Sender<bool>,
    },
}

#[derive(Clone)]
pub struct MatterRuntimeControl {
    commands: mpsc::UnboundedSender<MatterControlCommand>,
}

impl MatterRuntimeControl {
    pub async fn open_commissioning_window(
        &self,
        timeout_secs: u16,
    ) -> Result<MatterOnboardingData, String> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(MatterControlCommand::Open {
                timeout_secs,
                reply,
            })
            .map_err(|_| "Matter runtime is not accepting commands".to_string())?;
        result
            .await
            .map_err(|_| "Matter runtime stopped before opening commissioning".to_string())?
    }

    pub async fn close_commissioning_window(&self) -> Result<bool, String> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(MatterControlCommand::Close { reply })
            .map_err(|_| "Matter runtime is not accepting commands".to_string())?;
        result
            .await
            .map_err(|_| "Matter runtime stopped before closing commissioning".to_string())?
    }

    pub async fn factory_reset(&self) -> Result<MatterOnboardingData, String> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(MatterControlCommand::FactoryReset { reply })
            .map_err(|_| "Matter runtime is not accepting commands".to_string())?;
        result
            .await
            .map_err(|_| "Matter runtime stopped during factory reset".to_string())?
    }

    pub async fn has_fabrics(&self) -> Result<bool, String> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(MatterControlCommand::HasFabrics { reply })
            .map_err(|_| "Matter runtime is not accepting commands".to_string())?;
        result
            .await
            .map_err(|_| "Matter runtime stopped while reading its Fabric state".to_string())
    }
}

pub struct MatterRuntimeHandle {
    shutdown_tx: watch::Sender<bool>,
    control: MatterRuntimeControl,
    status_rx: watch::Receiver<MatterRuntimeStatus>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    thread: Option<JoinHandle<()>>,
}

impl MatterRuntimeHandle {
    pub fn status(&self) -> watch::Receiver<MatterRuntimeStatus> {
        self.status_rx.clone()
    }

    pub fn control(&self) -> MatterRuntimeControl {
        self.control.clone()
    }

    pub async fn shutdown(mut self) {
        let _ = self.shutdown_tx.send(true);
        for task in self.tasks.drain(..) {
            task.abort();
        }
        if let Some(thread) = self.thread.take() {
            let _ = tokio::task::spawn_blocking(move || thread.join()).await;
        }
    }
}

/// Start the Matter Bridge on a dedicated OS thread.
///
/// The development credential guard is deliberate: the embedded test DAC is
/// not suitable for production pairing. The Web Manager must expose this as an
/// explicit development-only option until production attestation is configured.
pub async fn start(
    state: AppState,
    config: MatterRuntimeConfig,
) -> anyhow::Result<MatterRuntimeHandle> {
    if !config.development_credentials {
        bail!(
            "Matter production attestation is not configured; explicitly enable development credentials only for lab/test commissioners"
        );
    }

    let interface = match config.network_interface.clone() {
        Some(interface) if !interface.trim().is_empty() => interface,
        _ => detect_default_route_interface()?,
    };
    let config = MatterRuntimeConfig {
        network_interface: Some(interface),
        ..config
    };

    prepare_storage_dir(&config.storage_dir)?;
    let registry_path = config.storage_dir.join("endpoints.json");
    let mut registry = PanelEndpointRegistry::load(&registry_path)
        .context("loading persistent Matter endpoint registry")?;
    let adapter = MatterCoreAdapter::new(state);
    let snapshot = adapter
        .snapshot_with_registry(&mut registry)
        .await
        .context("building Matter endpoint snapshot")?;

    if snapshot.panels.len() > MAX_PANEL_ENDPOINTS {
        bail!("Matter Bridge supports at most {MAX_PANEL_ENDPOINTS} panels");
    }

    let mut panel_senders = HashMap::new();
    let mut panel_receivers = HashMap::new();
    for panel in &snapshot.panels {
        let (sender, receiver) = watch::channel(panel.active);
        panel_senders.insert(panel.panel_id.clone(), sender);
        panel_receivers.insert(panel.panel_id.clone(), receiver);
    }
    let (display_sender, display_receiver) = watch::channel(snapshot.display_on);
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (commissioning_tx, commissioning_rx) = mpsc::unbounded_channel();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (status_tx, status_rx) = watch::channel(MatterRuntimeStatus::Starting);

    let thread_config = config.clone();
    let thread_snapshot = snapshot.clone();
    let thread_status = status_tx.clone();
    let thread_shutdown = shutdown_rx.clone();
    let thread = thread::Builder::new()
        .name("wallvision-matter".into())
        .spawn(move || {
            if let Err(error) = run_stack(
                thread_config,
                thread_snapshot,
                panel_receivers,
                display_receiver,
                command_tx,
                commissioning_rx,
                thread_shutdown,
                thread_status.clone(),
            ) {
                error!(%error, "Matter Bridge runtime stopped with an error");
                thread_status.send_replace(MatterRuntimeStatus::Failed(error.to_string()));
            }
        })
        .context("starting Matter Bridge thread")?;

    let command_task = tokio::spawn(command_worker(
        adapter.clone(),
        command_rx,
        shutdown_rx.clone(),
    ));
    let state_task = tokio::spawn(publish_state(
        adapter,
        registry,
        snapshot,
        panel_senders,
        display_sender,
        shutdown_rx,
        status_tx,
    ));

    Ok(MatterRuntimeHandle {
        shutdown_tx,
        control: MatterRuntimeControl {
            commands: commissioning_tx,
        },
        status_rx,
        tasks: vec![command_task, state_task],
        thread: Some(thread),
    })
}

async fn command_worker(
    adapter: MatterCoreAdapter,
    mut commands: mpsc::UnboundedReceiver<MatterCommand>,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            command = commands.recv() => {
                let Some(command) = command else { break; };
                match command {
                    MatterCommand::PanelState { panel_id, on } => {
                        if let Err(error) = adapter.set_panel_active(&panel_id, on).await {
                            warn!(%panel_id, on, %error, "Matter panel command rejected");
                        }
                    }
                    MatterCommand::DisplayPower(on) => {
                        if let Err(error) = adapter.set_display_power(on).await {
                            warn!(on, %error, "Matter display command rejected");
                        }
                    }
                }
            }
        }
    }
}

async fn publish_state(
    adapter: MatterCoreAdapter,
    mut registry: PanelEndpointRegistry,
    initial: BridgeSnapshot,
    panel_senders: HashMap<String, watch::Sender<bool>>,
    display_sender: watch::Sender<bool>,
    mut shutdown: watch::Receiver<bool>,
    status: watch::Sender<MatterRuntimeStatus>,
) {
    let initial_topology: BTreeMap<String, u16> = initial
        .panels
        .iter()
        .map(|panel| (panel.panel_id.clone(), panel.endpoint_id))
        .collect();
    let mut interval = tokio::time::interval(Duration::from_millis(500));

    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            _ = interval.tick() => {
                match adapter.snapshot_with_registry(&mut registry).await {
                    Ok(snapshot) => {
                        let current_topology: BTreeMap<String, u16> = snapshot
                            .panels
                            .iter()
                            .map(|panel| (panel.panel_id.clone(), panel.endpoint_id))
                            .collect();
                        if current_topology != initial_topology {
                            status.send_replace(MatterRuntimeStatus::RestartRequired);
                        }

                        for (panel_id, sender) in &panel_senders {
                            let active = snapshot
                                .panels
                                .iter()
                                .find(|panel| panel.panel_id == *panel_id)
                                .is_some_and(|panel| panel.active);
                            sender.send_replace(active);
                        }
                        display_sender.send_replace(snapshot.display_on);
                    }
                    Err(error) => warn!(%error, "could not synchronize Matter endpoint state"),
                }
            }
        }
    }
}

fn run_stack(
    config: MatterRuntimeConfig,
    snapshot: BridgeSnapshot,
    panel_states: HashMap<String, watch::Receiver<bool>>,
    display_state: watch::Receiver<bool>,
    commands: mpsc::UnboundedSender<MatterCommand>,
    commissioning: mpsc::UnboundedReceiver<MatterControlCommand>,
    mut shutdown: watch::Receiver<bool>,
    status: watch::Sender<MatterRuntimeStatus>,
) -> anyhow::Result<()> {
    let fabric_dir = config.storage_dir.join("fabrics");
    prepare_storage_dir(&fabric_dir)?;
    let _ = env_logger::try_init();

    let stack = MATTER_STACK.uninit().init_with(MatterStack::init(
        &TEST_DEV_DET,
        TEST_DEV_COMM,
        &TEST_DEV_ATT,
    ));
    let mut store = DirKvBlobStore::new(fabric_dir.clone());
    let reset_store = DirKvBlobStore::new(fabric_dir);
    let crypto = default_crypto(rand::rng(), DAC_PRIVKEY);
    let rng = crypto.rand().context("initializing Matter random source")?;

    futures_lite::future::block_on(stack.startup(&crypto, &mut store))
        .context("restoring Matter fabrics and commissioning state")?;
    let kv = stack.kv(store);
    let data_model = build_data_model(
        stack.matter(),
        rng,
        &snapshot,
        panel_states,
        display_state,
        commands,
    );

    let interface = config
        .network_interface
        .as_deref()
        .context("Matter network interface was not resolved")?;
    let netifs = MatterUplinkNetifs {
        interface: interface.to_string(),
    };
    let matter_future = stack.run_eth(
        PreexistingEthernet::new(StdNetStack::new(), netifs, &(), BuiltinMdns::new()),
        &crypto,
        data_model,
        kv,
        (),
    );

    let shutdown_future = async move {
        while !*shutdown.borrow() {
            if shutdown.changed().await.is_err() {
                break;
            }
        }
    };

    let mut commissioning = commissioning;
    let control_future = async {
        while let Some(command) = commissioning.recv().await {
            match command {
                MatterControlCommand::Open {
                    timeout_secs,
                    reply,
                } => {
                    let result = stack
                        .matter()
                        .open_basic_comm_window(timeout_secs.clamp(60, 900), &crypto, &())
                        .map_err(|error| error.to_string())
                        .and_then(|()| {
                            development_onboarding_data()
                                .map(|(manual_code, qr_payload)| MatterOnboardingData {
                                    manual_code,
                                    qr_payload,
                                })
                                .map_err(|error| error.to_string())
                        });
                    let _ = reply.send(result);
                }
                MatterControlCommand::Close { reply } => {
                    let result = stack
                        .matter()
                        .close_comm_window(&())
                        .map_err(|error| error.to_string());
                    let _ = reply.send(result);
                }
                MatterControlCommand::FactoryReset { reply } => {
                    let result = stack
                        .matter()
                        .factory_reset(stack.kv(reset_store.clone()))
                        .map_err(|error| error.to_string())
                        .and_then(|()| {
                            stack
                                .matter()
                                .open_basic_comm_window(300, &crypto, &())
                                .map_err(|error| error.to_string())
                        })
                        .and_then(|()| {
                            development_onboarding_data()
                                .map(|(manual_code, qr_payload)| MatterOnboardingData {
                                    manual_code,
                                    qr_payload,
                                })
                                .map_err(|error| error.to_string())
                        });
                    let _ = reply.send(result);
                }
                MatterControlCommand::HasFabrics { reply } => {
                    let _ = reply.send(stack.matter().has_fabrics());
                }
            }
        }
    };

    pin_mut!(matter_future, shutdown_future, control_future);
    status.send_replace(MatterRuntimeStatus::Running);
    match futures_lite::future::block_on(select(
        matter_future,
        select(shutdown_future, control_future),
    )) {
        Either::Left((result, _)) => {
            result.context("Matter network stack exited")?;
        }
        Either::Right((Either::Left(((), _)), _)) => {}
        Either::Right((Either::Right(((), _)), _)) => {}
    }
    status.send_replace(MatterRuntimeStatus::Stopped);
    Ok(())
}

fn build_data_model<'a>(
    matter: &'a rs_matter::Matter<'a>,
    mut rng: impl Rng + Copy,
    snapshot: &BridgeSnapshot,
    panel_states: HashMap<String, watch::Receiver<bool>>,
    display_state: watch::Receiver<bool>,
    commands: mpsc::UnboundedSender<MatterCommand>,
) -> impl DataModel + 'a {
    let mut node = DynamicNode::<MAX_ENDPOINTS>::new();
    assert!(node.add(ROOT_ENDPOINT.clone()).is_ok());
    assert!(node
        .add(Endpoint::new(
            AGGREGATOR_ENDPOINT_ID,
            devices!(DEV_TYPE_AGGREGATOR),
            clusters!(desc::DescHandler::CLUSTER),
        ))
        .is_ok());

    let mut handlers = BTreeMap::new();
    let mut panels = snapshot.panels.clone();
    panels.sort_by_key(|panel| panel.endpoint_id);

    for panel in panels {
        let state = panel_states
            .get(&panel.panel_id)
            .expect("state channel exists for every configured panel")
            .clone();
        let unique_id = format!("wallvision-panel-{}", panel.endpoint_id);
        let label = bounded_label(&panel.label);
        assert!(node
            .add(Endpoint::new(
                panel.endpoint_id,
                devices!(DEV_TYPE_WALLVISION_PANEL, DEV_TYPE_BRIDGED_NODE),
                clusters!(
                    desc::DescHandler::CLUSTER,
                    BridgedHandler::CLUSTER,
                    PanelHooks::CLUSTER
                ),
            ))
            .is_ok());

        handlers.insert(
            panel.endpoint_id,
            EndpointHandlers::new(
                panel.endpoint_id,
                unique_id,
                label,
                BridgeTarget::Panel(panel.panel_id),
                state,
                commands.clone(),
                Arc::new(AtomicBool::new(false)),
                &mut rng,
            ),
        );
    }

    assert!(node
        .add(Endpoint::new(
            DISPLAY_ENDPOINT_ID,
            devices!(DEV_TYPE_WALLVISION_DISPLAY, DEV_TYPE_BRIDGED_NODE),
            clusters!(
                desc::DescHandler::CLUSTER,
                BridgedHandler::CLUSTER,
                PanelHooks::CLUSTER
            ),
        ))
        .is_ok());
    handlers.insert(
        DISPLAY_ENDPOINT_ID,
        EndpointHandlers::new(
            DISPLAY_ENDPOINT_ID,
            "wallvision-display".to_string(),
            "WallVision Display".to_string(),
            BridgeTarget::Display,
            display_state,
            commands,
            Arc::new(AtomicBool::new(false)),
            &mut rng,
        ),
    );

    let metadata = MatterMetadata { node };
    let dispatcher = PanelDispatcher { handlers };
    let root = MatterStack::<0, EthNetwork>::root_handler(matter, &(), rng);
    let aggregator = desc::DescHandler::new_aggregator(Dataver::new_rand(&mut rng)).adapt();

    (
        metadata,
        EmptyHandler
            .chain(|endpoint, _| endpoint == ROOT_ENDPOINT_ID, Async(root))
            .chain(
                |endpoint, cluster| {
                    endpoint == AGGREGATOR_ENDPOINT_ID && cluster == desc::DescHandler::CLUSTER.id
                },
                Async(aggregator),
            )
            .chain(
                |endpoint, _| endpoint >= FIRST_PANEL_ENDPOINT_ID,
                Async(dispatcher),
            ),
    )
}

fn detect_default_route_interface() -> anyhow::Result<String> {
    let routes = std::fs::read_to_string("/proc/net/route")
        .context("reading IPv4 routing table to select Matter uplink")?;
    parse_default_route_interface(&routes)
        .context("no IPv4 default route found; set matter.network_interface explicitly")
}

fn parse_default_route_interface(routes: &str) -> Option<String> {
    let mut best: Option<(u32, String)> = None;
    for line in routes.lines().skip(1) {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() < 8 || fields[1] != "00000000" || fields[7] != "00000000" {
            continue;
        }
        let flags = u16::from_str_radix(fields[3], 16).unwrap_or(0);
        if flags & 0x1 == 0 || fields[0] == "lo" {
            continue;
        }
        let metric = fields[6].parse::<u32>().unwrap_or(u32::MAX);
        if best
            .as_ref()
            .map_or(true, |(best_metric, _)| metric < *best_metric)
        {
            best = Some((metric, fields[0].to_string()));
        }
    }
    best.map(|(_, interface)| interface)
}

fn bounded_label(label: &str) -> String {
    let mut result = String::new();
    for character in label.chars() {
        if result.len() + character.len_utf8() > 32 {
            break;
        }
        result.push(character);
    }
    if result.is_empty() {
        "WallVision Panel".to_string()
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn default_storage_is_private_and_development_credentials_are_off() {
        let config = MatterRuntimeConfig::default();
        assert_eq!(config.storage_dir, PathBuf::from(DEFAULT_STORAGE_DIR));
        assert!(!config.development_credentials);
    }

    #[test]
    fn development_onboarding_data_has_valid_matter_formats() {
        let (manual_code, qr_code) = development_onboarding_data().unwrap();

        assert_eq!(manual_code.len(), 13);
        assert!(manual_code.contains('-'));
        assert!(qr_code.starts_with("MT:"));
        assert!(qr_code.len() > 20);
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
        assert_eq!(MAX_ENDPOINTS, 256);
        assert!(MAX_FABRICS >= 5);
    }

    #[test]
    fn default_route_uses_the_lowest_metric_interface() {
        let routes = "Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT\nwlan0 00000000 0100A8C0 0003 0 0 600 00000000 0 0 0\neth0 00000000 0100A8C0 0003 0 0 100 00000000 0 0 0\nlo 00000000 00000000 0001 0 0 1 00000000 0 0 0";
        assert_eq!(
            parse_default_route_interface(routes).as_deref(),
            Some("eth0")
        );
    }

    #[test]
    fn endpoint_labels_are_bounded_by_utf8_bytes() {
        let label = "Камера".repeat(10);
        let bounded = bounded_label(&label);
        assert!(bounded.len() <= 32);
        assert!(bounded.is_char_boundary(bounded.len()));
    }
}
