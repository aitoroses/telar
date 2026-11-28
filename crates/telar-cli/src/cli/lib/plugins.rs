use core::mem;
use std::collections::BTreeMap;
use telar_core::protocol::Namespace;
use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
use telar_powers::process::ProcessPower;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PluginSpec {
    pub namespace: Namespace,
    pub command: AllowedCommand,
}

#[derive(Default)]
pub(super) struct PluginArgParser {
    active_ns: Option<Namespace>,
    active_exec: Option<String>,
    active_args: Vec<String>,
    specs: BTreeMap<Namespace, AllowedCommand>,
}

impl PluginArgParser {
    pub(super) fn start_plugin(&mut self, raw_ns: &str) -> Result<(), String> {
        self.finish_active()?;
        let ns = Namespace::new(raw_ns)
            .map_err(|err| format!("invalid --plugin namespace {raw_ns:?}: {err}"))?;
        if self.specs.contains_key(&ns) {
            return Err(format!("duplicate --plugin namespace {ns}"));
        }
        self.active_ns = Some(ns);
        Ok(())
    }

    pub(super) fn set_exec(&mut self, raw_exec: &str) -> Result<(), String> {
        if self.active_ns.is_none() {
            return Err(String::from("--exec requires a preceding --plugin <ns>"));
        }
        if self.active_exec.is_some() {
            return Err(String::from("duplicate --exec for the same --plugin group"));
        }
        self.active_exec = Some(raw_exec.to_owned());
        Ok(())
    }

    pub(super) fn push_arg(&mut self, value: &str) -> Result<(), String> {
        if self.active_ns.is_none() {
            return Err(String::from("--arg requires a preceding --plugin <ns>"));
        }
        self.active_args.push(value.to_owned());
        Ok(())
    }

    pub(super) fn finish_active(&mut self) -> Result<(), String> {
        let Some(ns) = self.active_ns.take() else {
            return Ok(());
        };
        let args = mem::take(&mut self.active_args);
        let Some(exec) = self.active_exec.take() else {
            return Err(format!("--plugin {ns} requires --exec <bin>"));
        };
        let command = AllowedCommand::new(exec, args)
            .map_err(|err| format!("invalid --exec for --plugin {ns}: {err}"))?;
        self.specs.insert(ns, command);
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<Vec<PluginSpec>, String> {
        self.finish_active()?;
        Ok(self
            .specs
            .into_iter()
            .map(|(namespace, command)| PluginSpec { namespace, command })
            .collect())
    }
}

pub(super) type MintedPlugins = (ProcessPower, BTreeMap<Namespace, AllowedCommand>);

pub(super) fn mint_process_power(specs: &[PluginSpec]) -> Result<MintedPlugins, String> {
    let allowed_execs: Vec<AllowedCommand> = specs.iter().map(|s| s.command.clone()).collect();
    let kind = PowerKind::Process { allowed_execs };
    let grant = GrantIssuer::new(vec![kind.clone()])
        .issue(kind)
        .map_err(|err| err.to_string())?;
    let power = ProcessPower::from_grant(grant).map_err(|err| err.to_string())?;
    let map = specs
        .iter()
        .map(|s| (s.namespace.clone(), s.command.clone()))
        .collect();
    Ok((power, map))
}
