#![cfg(test)]
use super::super::installation::plugin_factory_with_declaration;
use super::JsPool;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use telar_core::protocol::{NamespacedName, Sha256Hex, sha256_bytes_hex};
use telar_core::world::GateError;
use telar_js::plugin::VerifiedModule;
use telar_scenario::plugin::{
    PluginError, PluginHost, PluginSet, StdioSendGate, decode_wire_frame,
};

fn declaration(hook: &str) -> String {
    format!(
        r#"{{"type":"declare","v":1,"name":"probe","capabilities":[],"opens":[],"fills":["hook:probe.{hook}"],"wraps":[]}}"#
    )
}

type SharedHost = Rc<RefCell<PluginHost>>;

fn setup(admitted: &str) -> (SharedHost, Arc<JsPool>) {
    let source = format!(
        r#"export const declare = {};
        export function call(f) {{ return {{ type: "answer", id: f.id, value: true }}; }}"#,
        declaration("send")
    );
    let hash = Sha256Hex::new(sha256_bytes_hex(source.as_bytes())).unwrap();
    let module = VerifiedModule::from_bytes(source.as_bytes(), &hash).unwrap();
    let frame = decode_wire_frame(admitted).unwrap();
    let (ns, factory) = plugin_factory_with_declaration("probe", module, &frame, None).unwrap();
    let pool = factory.pool();
    let mut plugins = PluginSet::empty();
    plugins.insert_module(ns, factory);
    (Rc::new(RefCell::new(PluginHost::new(Some(&plugins)))), pool)
}

#[test]
fn checking_a_hook_does_not_boot_a_vm_until_the_first_call() {
    let (host, pool) = setup(&declaration("send"));
    let hook = NamespacedName::new("probe.send").unwrap();
    let missing = NamespacedName::new("probe.other").unwrap();
    assert!(matches!(
        StdioSendGate::from_host(missing, Rc::clone(&host)),
        Err(GateError::PluginRequired { .. })
    ));
    let _gate = StdioSendGate::from_host(hook.clone(), Rc::clone(&host)).unwrap();
    host.borrow_mut().shutdown().unwrap();
    assert!(pool.idle.lock().unwrap().is_empty());
    let (host, pool) = setup(&declaration("send"));
    let _gate = StdioSendGate::from_host(hook.clone(), Rc::clone(&host)).unwrap();
    let (id, _) = host
        .borrow_mut()
        .call_hook(&hook, serde_json::Value::Null)
        .unwrap();
    assert_eq!(id, "h-1");
    host.borrow_mut().shutdown().unwrap();
    assert_eq!(pool.idle.lock().unwrap().len(), 1);
}

#[test]
fn a_different_live_declaration_refuses_the_call() {
    let (host, _) = setup(&declaration("other"));
    let hook = NamespacedName::new("probe.send").unwrap();
    let result = host.borrow_mut().call_hook(&hook, serde_json::Value::Null);
    assert!(matches!(result, Err(PluginError::BadDeclare { .. })));
}
#[test]
fn the_admitted_hook_still_requires_the_registered_capabilities() {
    let frame = declaration("send").replace(r#""capabilities":[]"#, r#""capabilities":["read"]"#);
    let (host, pool) = setup(&frame);
    let hook = NamespacedName::new("probe.send").unwrap();
    let err = StdioSendGate::from_host(hook, Rc::clone(&host)).unwrap_err();
    assert!(matches!(err, GateError::Failed { message } if message.contains("not granted")));
    host.borrow_mut().shutdown().unwrap();
    assert!(pool.idle.lock().unwrap().is_empty());
}
