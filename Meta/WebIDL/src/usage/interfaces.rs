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
            let arguments = match &usage.member.kind {
                MemberKind::Attribute { ty, readonly, .. } => {
                    let ty = model.resolve_type(ty);
                    if !ty.is_event_handler() {
                        self.name_type(
                            mapper,
                            &ty,
                            ConversionDirections {
                                from_js: !readonly || ty.observable_array_element().is_some(),
                                to_js: true,
                            },
                        )?;
                    }
                    continue;
                }
                MemberKind::Operation {
                    return_type, arguments, ..
                } => {
                    self.name_type(mapper, &model.resolve_type(return_type), ConversionDirections::TO_JS)?;
                    arguments
                }
                MemberKind::Constructor { arguments } if !attributes.contains("HTMLConstructor") => arguments,
                MemberKind::AsyncIterable { arguments, .. } => arguments,
                _ => continue,
            };
            for argument in arguments {
                self.name_type(mapper, &model.resolve_type(&argument.ty), ConversionDirections::FROM_JS)?;
            }
        }
        Ok(())
    }
}
