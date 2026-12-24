/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use serde_json::{Value, json};

use crate::resolve::{Interface, Model, Module};
use crate::syntax::{AttributeModifier, InterfaceKind, MemberKind};

pub fn inventory(modules: &[Module], model: &Model<'_>) -> Value {
    let inputs: Vec<_> = modules.iter().map(|module| &module.source.path).collect();
    let interfaces: Vec<_> = model.interfaces.values().map(interface_inventory).collect();
    json!({ "inputs": inputs, "interfaces": interfaces })
}

fn interface_inventory(interface: &Interface<'_>) -> Value {
    let kind = match interface.kind {
        InterfaceKind::Namespace => "namespace",
        InterfaceKind::Interface => "interface",
        InterfaceKind::CallbackInterface => "callback interface",
        InterfaceKind::Mixin => unreachable!(),
    };
    let mut attributes = Vec::new();
    let mut static_attributes = Vec::new();
    let mut operations = Vec::new();
    let mut static_operations = Vec::new();
    let mut constants = Vec::new();
    let mut constructors = 0;
    for usage in &interface.members {
        match &usage.member.kind {
            MemberKind::Attribute { name, modifier, .. } => {
                if *modifier == AttributeModifier::Static {
                    static_attributes.push(name);
                } else {
                    attributes.push(name);
                }
            }
            MemberKind::Operation {
                name: Some(name),
                special: None,
                is_static,
                ..
            } => {
                if *is_static {
                    static_operations.push(name);
                } else {
                    operations.push(name);
                }
            }
            MemberKind::Constant { name, .. } => constants.push(name),
            MemberKind::Constructor { .. } => constructors += 1,
            _ => (),
        }
    }

    json!({
        "name":interface.name,
        "kind":kind,
        "parent":interface.parent.unwrap_or_default(),
        "rust":interface.implemented_in_rust(),
        "id":interface.id,
        "attributes":attributes,
        "operations":operations,
        "static_attributes":static_attributes,
        "static_operations":static_operations,
        "constants":constants,
        "constructors":constructors,
    })
}
