/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::check_attributes;
use crate::emit::Path;
use crate::names::module_name;
use crate::resolve::{Interface, MemberUse, Model};
use crate::syntax::{MemberKind, TypeKind};

pub(super) fn reflected_attribute_number(
    model: &Model<'_>,
    receiver: &Interface<'_>,
    usage: &MemberUse<'_>,
) -> Result<Path, String> {
    let MemberKind::Attribute {
        name,
        ty,
        readonly: false,
        is_static: false,
        inherit: false,
        stringifier: false,
    } = &usage.member.kind
    else {
        return Err("[Reflect] requires a writable regular attribute".into());
    };
    if receiver.name == "ElementInternals" {
        check_attributes(&usage.extended_attributes, &["Reflect", "CEReactions"])?;
        let supported = match &ty.kind {
            TypeKind::Named(name) => matches!(name.as_str(), "DOMString" | "Element"),
            TypeKind::Parameterized { name, parameters } if name == "FrozenArray" => {
                matches!(parameters.as_slice(), [element] if element.is_named("Element") && !element.nullable)
            }
            _ => false,
        };
        if !ty.nullable || !ty.extended_attributes.0.is_empty() || !supported {
            return Err(format!("unsupported reflected type on ElementInternals.{name}"));
        }
    } else if !model
        .inheritance_stack(receiver)
        .iter()
        .any(|base| base.name == "Element")
    {
        return Err(format!("{} is not a reflection target", receiver.name));
    } else {
        check_attributes(
            &usage.extended_attributes,
            &[
                "CEReactions",
                "Enumerated",
                "LegacyNullToEmptyString",
                "Reflect",
                "ReflectDefault",
                "ReflectRange",
                "ReflectNonNegative",
                "ReflectPositive",
                "ReflectPositiveWithFallback",
                "URL",
                "Unscopable",
            ],
        )?;
    }

    // The shared reflection table assigns the numbers across all implementation languages.
    let interface = module_name(receiver.name).to_ascii_uppercase();
    let attribute = module_name(name).to_ascii_uppercase();
    Ok(Path::new(format!(
        "crate::bindings::generated::reflected_attributes::{interface}_{attribute}"
    )))
}
