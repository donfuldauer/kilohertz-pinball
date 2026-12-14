//! Load geometry fixtures with no rules side effects, including on hosts
//! which supply their own backend.
use pin_core::{HostCtx, ScriptError, SwitchEdge, TableScriptBackend, ids::SwitchId};
use pin_sim::{ExternalScript, SimConfig, SimError, Simulation};
use std::path::Path;

struct NoRules;

impl TableScriptBackend for NoRules {
    fn on_init(&mut self, _: &mut HostCtx) {}
    fn on_tick(&mut self, _: &mut HostCtx) {}
    fn on_switch_edge(&mut self, _: SwitchId, _: SwitchEdge, _: &mut HostCtx) {}
    fn apply_reload(&mut self, _: &[u8]) -> Result<(), ScriptError> {
        Ok(())
    }
}

impl ExternalScript for NoRules {}

pub fn load(path: &Path) -> Result<Simulation, SimError> {
    Simulation::load_from_vfs_with_script(
        &pin_assets::Vfs::open(path)?,
        SimConfig::default(),
        &mut |_, _, _| Ok(Box::new(NoRules)),
    )
}
