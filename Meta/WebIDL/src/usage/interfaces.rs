/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{ConversionDirections, DefinitionUsage};
use crate::resolve::Interface;
use crate::syntax::MemberKind;
use crate::types::TypeMapper;

impl DefinitionUsage {
    pub(super) fn rust_bindings(
        &mut self,
        mapper: &TypeMapper<'_, '_>,
        interface: &Interface<'_>,
    ) -> Result<(), String> {
        let model = mapper.model;
        for usage in &interface.members {
            let attributes = &usage.extended_attributes;
            if attributes.contains("FIXME") {
                continue;
            }
            let returns_js_value = attributes.contains("ReturnsJSValue");
            let arguments = match &usage.member.kind {
                MemberKind::Attribute { idl_type, readonly, .. } => {
                    let idl_type = model.resolve_type(idl_type);
                    let observable_array = idl_type.observable_array_element().is_some();
                    let from_js = !readonly || observable_array;
                    let to_js = !returns_js_value || observable_array;
                    if !model.is_event_handler(&idl_type) && (from_js || to_js) {
                        self.name_type(mapper, &idl_type, ConversionDirections { from_js, to_js })?;
                    }
                    continue;
                }
                MemberKind::Operation {
                    return_type, arguments, ..
                } => {
                    if !returns_js_value {
                        self.name_type(mapper, &model.resolve_type(return_type), ConversionDirections::TO_JS)?;
                    }
                    arguments
                }
                MemberKind::Constructor { arguments } if !attributes.contains("HTMLConstructor") => arguments,
                MemberKind::AsyncIterable { arguments, .. } => arguments,
                _ => continue,
            };
            for argument in arguments {
                self.name_type(
                    mapper,
                    &model.resolve_type(&argument.idl_type),
                    ConversionDirections::FROM_JS,
                )?;
            }
        }
        Ok(())
    }
}
