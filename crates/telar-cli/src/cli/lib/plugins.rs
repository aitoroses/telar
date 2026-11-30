use super::installation::{load_installation, load_installation_in};
use super::js_transport::installation_capabilities;
use std::path::Path;
use telar_core::case::Refusal;
use telar_scenario::plugin::PluginSet;

#[derive(Clone, Copy)]
pub(super) enum InstallationSource<'a> {
    Cwd,
    Dir(&'a Path),
    None,
}

pub(super) fn load_plugins_from(
    source: InstallationSource<'_>,
) -> Result<Option<PluginSet>, Refusal> {
    let loaded = match source {
        InstallationSource::Cwd => load_installation()?,
        InstallationSource::Dir(dir) => load_installation_in(dir)?,
        InstallationSource::None => None,
    };
    Ok(loaded.map(|(namespace, factory)| {
        let mut plugins = PluginSet::empty();
        plugins.insert_module_with_capabilities(namespace, factory, installation_capabilities());
        plugins
    }))
}
