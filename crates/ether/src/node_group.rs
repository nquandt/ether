//! From the settings of the node to its sandbox groups: what the node offers,
//! and the local group of this machine.

use std::sync::Arc;

use ether_sandbox::harness::{aca_state, msb_state, start_slots};
use ether_sandbox::sandbox::*;

/// What a node offers runs, from its config alone (before its group's
/// probe answers), or none for a node with no slots.
pub fn configured_capacity(cfg: &ether_config::config::NodeConfig) -> Option<Capacity> {
    (cfg.slots > 0).then(|| Capacity {
        slots: cfg.slots as u32,
        free: cfg.slots as u32,
        kinds: vec![cfg.sandbox],
        images: images_of(cfg.sandbox),
        labels: cfg.labels.clone(),
        repos: Vec::new(),
        idle: 0,
        suspended: 0,
        image_missing: cfg.sandbox_image_missing,
        memory_short: false,
        at: 0,
    })
}

/// The local group of this machine for the node config's kind, with the ACA
/// sandbox group of the config's `aca` as a second backend (kind `aca`), or
/// none for a node with no slots.
/// `proxy` is the egress proxy of the local backend.
pub fn local_group(
    cfg: &ether_config::config::NodeConfig,
    data_dir: &std::path::Path,
    proxy: Arc<egress::EgressProxy>,
) -> Option<Arc<LocalGroup>> {
    if cfg.slots == 0 {
        return None;
    }
    let mut backends: Vec<(SandboxKind, Arc<dyn SandboxGroup>)> = Vec::new();
    if let Some(b) = local_backend(cfg, data_dir, proxy) {
        backends.push((cfg.sandbox, b));
    }
    if let Some(a) = &cfg.aca {
        match aca::AcaGroup::from_config(a) {
            Ok(g) => backends.push((
                SandboxKind::Aca,
                Arc::new(g.delete_after(ether_sandbox::names::delete_after(cfg.sandbox_keep_ms))),
            )),
            Err(e) => eprintln!("the ACA sandbox group: {e}"),
        }
    }
    if backends.is_empty() {
        return None;
    }
    Some(Arc::new(LocalGroup::new(backends, cfg.slots as u32)))
}

/// The backend of the config's own kind (none for `aca`, which comes from
/// the config's `aca`).
fn local_backend(
    cfg: &ether_config::config::NodeConfig,
    data_dir: &std::path::Path,
    proxy: Arc<egress::EgressProxy>,
) -> Option<Arc<dyn SandboxGroup>> {
    let backend: Arc<dyn SandboxGroup> = match cfg.sandbox {
        SandboxKind::Host => Arc::new(host::HostGroup::new(
            data_dir.join("sandboxes"),
            proxy,
            cfg.slots as u32,
        )),
        SandboxKind::Microsandbox => Arc::new(msb::MsbGroup::new(
            cfg.msb_home.clone(),
            images_of(SandboxKind::Microsandbox),
            proxy,
            cfg.slots as u32,
        )),
        SandboxKind::Aca => return None,
    };
    Some(backend)
}

/// Probes the sandbox driver of `cfg` and sets its slots for this start (see
/// [`start_slots`]). Returns what to tell the person.
pub async fn check_slots(cfg: &mut ether_config::config::NodeConfig) -> Option<String> {
    if cfg.slots == 0 {
        return None;
    }
    let probe = match cfg.sandbox {
        SandboxKind::Microsandbox => msb_state(cfg.msb_home.as_deref()).await,
        SandboxKind::Host => Ok(true),
        SandboxKind::Aca => aca_state(cfg.aca.as_ref()).await,
    };
    cfg.sandbox_image_missing = probe == Ok(false);
    let (slots, note) = start_slots(cfg.sandbox, cfg.slots, probe);
    cfg.slots = slots;
    note
}
