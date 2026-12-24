/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::check_attributes;
use crate::emit::Path;
use crate::names::module_name;
use crate::resolve::{Interface, MemberUse};
use crate::syntax::{AttributeModifier, MemberKind};

pub(super) fn reflected_attribute_number(receiver: &Interface<'_>, usage: &MemberUse<'_>) -> Result<Path, String> {
    let MemberKind::Attribute {
        name,
        readonly: false,
        modifier: AttributeModifier::Regular,
        ..
    } = &usage.member.kind
    else {
        return Err("[Reflect] requires a writable regular attribute".into());
    };
    check_attributes(
        usage,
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

    // The shared reflection table assigns the numbers across all implementation languages.
    let interface = module_name(receiver.name).to_ascii_uppercase();
    let attribute = module_name(name).to_ascii_uppercase();
    Ok(Path::new(format!(
        "crate::bindings::generated::reflected_attributes::{interface}_{attribute}"
    )))
}
