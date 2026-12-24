/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use indexmap::IndexSet;

use super::objects::{Constructor, Interface, Property};
use super::{Bindings, NativeMember, check_attributes, layout, member_target, method_name, stem};
use crate::emit::member::{Operation, create_operation_function};
use crate::emit::overload::Overload;
use crate::emit::{Expr, Ident, Path};
use crate::names::{local_name, rust_identifier};
use crate::resolve::MemberUse;
use crate::syntax::{MemberKind, TypeName};

impl<'a> Bindings<'a> {
    pub(super) fn operation(
        &self,
        usage: &MemberUse<'a>,
        group: &'a crate::overloads::OverloadGroup,
        output: &mut Interface<'a>,
    ) -> Result<(), String> {
        let indices = &group.indices;
        let receiver = output.idl;
        let (name, is_static, constructor) = match &usage.member.kind {
            MemberKind::Constructor { .. } => (receiver.name, false, true),
            MemberKind::Operation {
                name: Some(name),
                is_static,
                ..
            } => (name.as_str(), *is_static, false),
            _ => unreachable!(),
        };
        let Some(&first) = indices.first() else {
            output.properties.push(Property::UnimplementedOperation { name });
            return Ok(());
        };

        let usage = &receiver.members[first];
        let target = member_target(receiver, &usage.extended_attributes, name, is_static);
        let mut operations = Vec::new();
        let mut methods = IndexSet::new();
        let mut add_overload = |member: &'a MemberUse<'a>| -> Result<(), String> {
            let attributes = &member.extended_attributes;
            if constructor {
                if attributes.contains("CreatesPromise") {
                    return Err("[CreatesPromise] requires a promise-returning operation".into());
                }
                check_attributes(member, &["ImplementedAs"])?;
            } else if attributes.contains("Default") {
                check_attributes(member, &["Default", "Unscopable"])?;
            }
            if attributes.contains("DirectGetter")
                && (indices.len() != 1
                    || is_static
                    || attributes.contains("LegacyUnforgeable")
                    || !matches!(&member.member.kind, MemberKind::Operation { arguments, .. } if arguments.is_empty()))
            {
                return Err(format!(
                    "[DirectGetter] requires one regular zero-argument operation on {name}"
                ));
            }
            if indices.len() > 1 && !attributes.contains("ImplementedAs") {
                return Err(format!("overload of {name} has no [ImplementedAs]"));
            }
            if member.exposure != usage.exposure {
                return Err(format!("overloads of {name} have different [Exposed]"));
            }
            for attribute in [
                "LegacyUnforgeable",
                "NeedsCallerRealm",
                "ReturnsValuesOfOtherWorlds",
                "SecureContext",
                "Experimental",
                "NavigatorCompatibilityMode",
            ] {
                if attributes.get(attribute) != usage.extended_attributes.get(attribute) {
                    return Err(format!("overloads of {name} have different [{attribute}]"));
                }
            }
            let parameters = match &member.member.kind {
                MemberKind::Operation {
                    arguments,
                    return_type,
                    special,
                    ..
                } => {
                    if attributes.contains("Default") {
                        let idl_type = self.model.resolve_type(return_type);
                        if name != "toJSON"
                            || is_static
                            || special.is_some()
                            || !arguments.is_empty()
                            || idl_type.nullable
                            || !idl_type.is(TypeName::Object)
                        {
                            return Err("invalid [Default] operation".into());
                        }
                    }
                    arguments.as_slice()
                }
                MemberKind::Constructor { arguments } => arguments.as_slice(),
                _ => unreachable!(),
            };
            let mut locals = IndexSet::new();
            for parameter in parameters {
                if !locals.insert(local_name(&parameter.name)) {
                    return Err(format!("duplicate argument {} of {name}", parameter.name));
                }
            }
            let call = if attributes.contains("Default") {
                Operation::DefaultToJson
            } else {
                let identifier = method_name(attributes, if constructor { "construct" } else { name })?;
                let method = Path::new(format!("Implementation::{identifier}"));
                if indices.len() > 1 && !methods.insert(identifier) {
                    return Err(format!(
                        "overloads of {name} must name distinct Rust methods with [ImplementedAs]"
                    ));
                }
                let arguments = locals.into_iter().map(Expr::new).collect();
                if constructor {
                    output.constructors.push(Constructor {
                        parameters,
                        method,
                        arguments,
                    });
                    return Ok(());
                }
                let result = self.mapper.result(member)?;
                let ce_reactions = attributes.contains("CEReactions");
                if ce_reactions && result.is_promise() {
                    return Err("promise-returning operation with [CEReactions]".into());
                }
                Operation::Method {
                    method,
                    arguments,
                    result,
                    ce_reactions,
                }
            };
            operations.push(Overload { parameters, call });
            Ok(())
        };
        for &index in indices {
            let member = &receiver.members[index];
            add_overload(member).map_err(|error| member.diagnostic(receiver.name, error))?;
        }
        if constructor {
            output.constructor_overloads = &group.by_arity;
            return Ok(());
        }

        let diagnostic = |error| usage.diagnostic(receiver.name, error);
        let promise = operations[0].call.returns_promise();
        if operations
            .iter()
            .any(|operation| operation.call.returns_promise() != promise)
        {
            return Err(diagnostic(format!("only some overloads of {name} return a promise")));
        }
        let prefix = if is_static { "static_" } else { "" };
        let function = Ident::new(format!("{prefix}{}_function", stem(&rust_identifier(name))));
        let (target, method) = output.native_entry(
            target,
            usage,
            &function,
            &function,
            NativeMember::Operation(&operations),
        );
        let (native, length) = create_operation_function(&self.mapper, target, &function, operations, &group.by_arity)
            .map_err(diagnostic)?;
        output.add_native(&function, native).map_err(diagnostic)?;
        if usage.extended_attributes.contains("Default") {
            output.add_native(
                &Ident::new("default_to_json"),
                self.default_to_json(receiver).map_err(diagnostic)?,
            )?;
        }
        output.properties.push(Property::Operation {
            is_static,
            layout: layout::property_layout(self.model, receiver, usage).map_err(diagnostic)?,
            name,
            method,
            length,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolve::{Model, Module};

    fn emit(declarations: &str, members: &str) -> Result<String, String> {
        let modules = [Module::fixture(
            "DOM/A.idl",
            format!("{declarations} [Exposed=*, ImplementedIn=Rust] interface A {{ {members} }};"),
        )?];
        let model = Model::resolve(&modules)?;
        Ok(Bindings::new(&model).interface("A")?.into_string())
    }

    #[test]
    fn registration_uses_the_shortest_type_list_and_one_entry_point() {
        let module = emit(
            "",
            "[ImplementedAs=by_name] boolean has(DOMString name);
             [ImplementedAs=by_index] boolean has(unsigned long index, optional boolean strict = false);",
        )
        .unwrap();
        assert_eq!(module.matches("fn has_function(").count(), 1);
        assert!(module.contains("web_native!(has_function), 1"));
        assert!(module.contains("Implementation::by_name(&implementation, cx, idl_name)"));
        assert!(module.contains("Implementation::by_index(&implementation, cx, idl_index, idl_strict)"));
    }

    #[test]
    fn only_annotated_operations_can_return_values_of_other_worlds() {
        let module = emit(
            "",
            "[ReturnsValuesOfOtherWorlds] any evaluateInWorld(DOMString worldName, DOMString source);
             any evaluate(DOMString source);",
        )
        .unwrap();
        assert!(module.contains("raw_native!(evaluate_in_world_function)"));
        assert!(module.contains("EVALUATE_FUNCTION_NATIVE"));
        assert_eq!(module.matches("Ok(result.into_value_for_script())").count(), 1);
        assert_eq!(module.matches("Ok(cx.return_value(result))").count(), 1);

        for member in [
            "[ReturnsValuesOfOtherWorlds] DOMString evaluate();",
            "[ReturnsValuesOfOtherWorlds, CreatesPromise] any evaluate();",
        ] {
            assert!(
                emit("", member)
                    .unwrap_err()
                    .contains("requires an operation returning any")
            );
        }
    }

    #[test]
    fn overload_errors_point_to_the_failing_declaration_once() {
        let error = emit(
            "",
            "[ImplementedAs=first, ReturnsValuesOfOtherWorlds] any read(long index);\n[ImplementedAs=second, ReturnsValuesOfOtherWorlds] DOMString read(DOMString key);",
        ).unwrap_err();
        assert_eq!(error.matches("DOM/A.idl:").count(), 1, "{error}");
        assert!(error.starts_with("DOM/A.idl:2:1:"), "{error}");
        assert!(
            error.contains("ImplementedAs=second") && !error.contains("ImplementedAs=first"),
            "{error}"
        );
    }

    #[test]
    fn static_overloads_use_no_receiver() {
        let module = emit(
            "",
            "[ImplementedAs=one] static boolean supports(DOMString condition);
             [ImplementedAs=two] static boolean supports(DOMString name, DOMString value);",
        )
        .unwrap();
        assert!(module.contains("Implementation::one(cx, idl_condition)"));
        assert!(module.contains("Implementation::two(cx, idl_name, idl_value)"));
        assert!(!module.contains("this_implementation("));
    }

    #[test]
    fn scroll_overloads_create_promises_even_with_no_arguments() {
        let module = emit(
            "dictionary ScrollToOptions {};",
            "[CreatesPromise, ImplementedAs=scroll] Promise<undefined> scroll(optional ScrollToOptions options = {});
             [CreatesPromise, ImplementedAs=scroll_coordinates] Promise<undefined> scroll(unrestricted double x, unrestricted double y);",
        )
        .unwrap();
        assert!(module.contains("web_native!(scroll_function), 0"));
        let (_, dispatch) = module.split_once("match vm.argument_count().min(2)").unwrap();
        let (empty, rest) = dispatch.split_once("1 => {").unwrap();
        let (options, coordinates) = rest.split_once("2 => {").unwrap();
        for arm in [empty, options] {
            let conversion = arm.find("let idl_options =").unwrap();
            let promise = arm.find("let promise =").unwrap();
            let call = arm.find("Implementation::scroll(").unwrap();
            assert!(conversion < promise && promise < call);
            assert!(arm.contains("StoredPromise::from(promise), idl_options)"));
        }
        assert!(coordinates.contains("Implementation::scroll_coordinates("));
        assert!(coordinates.contains("StoredPromise::from(promise), idl_x, idl_y)"));
        assert_eq!(dispatch.matches("reject_on_exception(").count(), 1);
    }

    #[test]
    fn creates_the_promise_after_selecting_and_converting_the_overload() {
        let module = emit(
            "[ImplementedIn=Rust] interface ImageBitmap {};
             typedef ImageBitmap ImageBitmapSource;
             dictionary ImageBitmapOptions {};",
            "[CreatesPromise, ImplementedAs=create_image_bitmap] Promise<ImageBitmap> createImageBitmap(
                 ImageBitmapSource image, optional ImageBitmapOptions options = {});
             [CreatesPromise, ImplementedAs=create_image_bitmap_with_source_rectangle] Promise<ImageBitmap> createImageBitmap(
                 ImageBitmapSource image, long sx, long sy, long sw, long sh, optional ImageBitmapOptions options = {});",
        )
        .unwrap();
        let body = module.split_once("fn create_image_bitmap_function(").unwrap().1;
        assert_eq!(body.matches("reject_on_exception(").count(), 1);
        assert_eq!(body.matches("promise.to_js(cx)").count(), 4);
        let mut arms = body.split("let promise = crate::bindings::promise::create_promise(cx.vm(), cx.realm());");
        let prefix = arms.next().unwrap();
        assert!(prefix.find("match vm.argument_count()").unwrap() < prefix.find("let idl_options =").unwrap());
        let calls: Vec<_> = arms.map(|arm| arm.split_whitespace().collect::<String>()).collect();
        assert_eq!(calls.len(), 4);
        for (arm, method) in calls.iter().zip([
            "create_image_bitmap",
            "create_image_bitmap",
            "create_image_bitmap_with_source_rectangle",
            "create_image_bitmap_with_source_rectangle",
        ]) {
            assert!(arm.starts_with(&format!(
                "let()=Implementation::{method}(&implementation,cx,crate::bindings::world::StoredPromise::from(promise),idl_image,"
            )));
        }
    }

    #[test]
    fn creates_promise_applies_only_to_the_selected_native_method() {
        let module = emit(
            "",
            "[CreatesPromise, ImplementedAs=request] Promise<any> request(long id);
             [ImplementedAs=by_name] Promise<any> request(DOMString name);",
        )
        .unwrap();
        assert_eq!(module.matches("StoredPromise::from(promise)").count(), 1);
        assert!(module.contains(
            "let result: crate::bindings::world::Promise<'_> = Implementation::by_name(&implementation, cx, idl_name)"
        ));
    }

    #[test]
    fn constructors_share_wrapper_creation() {
        let module = emit(
            "",
            "[ImplementedAs=from_count] constructor(unsigned long count);
             [ImplementedAs=from_label] constructor(DOMString label);",
        )
        .unwrap();
        assert_eq!(module.matches("fn construct(").count(), 1);
        assert_eq!(
            module.matches("interface::construct_wrapper::<Implementation>").count(),
            1
        );
        assert_eq!(module.matches("interface::prototype_from_new_target(").count(), 2);
        for argument in ["count", "label"] {
            let conversion = module.split_once(&format!("let idl_{argument} =")).unwrap().1;
            let lookup = conversion.find("interface::prototype_from_new_target(").unwrap();
            let call = conversion
                .find(&format!("Implementation::from_{argument}(cx, idl_{argument})"))
                .unwrap();
            assert!(lookup < call);
        }
        assert!(module.contains(r#"constructor, "A", 1, INTERFACE_NAME,"#));
    }

    #[test]
    fn inconsistent_groups_report_errors() {
        for (members, reason) in [
            (
                "[ImplementedAs=f] undefined f(long a, DOMString b);
                 [ImplementedAs=g] undefined f(short a, long b);",
                "different types or optionality",
            ),
            (
                "[ImplementedAs=f] constructor(long a, DOMString b);
                 [ImplementedAs=g] constructor(optional long a, optional long b);",
                "different types or optionality",
            ),
            ("undefined f(); undefined f(long value);", "no [ImplementedAs]"),
            (
                "[ImplementedAs=f] undefined f(); [ImplementedAs=g] undefined f(sequence<symbol> values);",
                "symbol",
            ),
            (
                "[ImplementedAs=f] undefined f(long x); [ImplementedAs=f] undefined f(long x, long y);",
                "distinct Rust methods",
            ),
            (
                "[ImplementedAs=f] undefined f(long x); [ImplementedAs=g, SecureContext] undefined f(DOMString x);",
                "different [SecureContext]",
            ),
            (
                "[ImplementedAs=f, ReturnsValuesOfOtherWorlds] any f(long x); [ImplementedAs=g] any f(DOMString x);",
                "different [ReturnsValuesOfOtherWorlds]",
            ),
            (
                "[ImplementedAs=f] boolean f(long x); [ImplementedAs=g] Promise<any> f(DOMString x);",
                "return a promise",
            ),
            (
                "[ImplementedAs=f, CreatesPromise] boolean f(long x); [ImplementedAs=g] boolean f(DOMString x);",
                "requires a promise-returning operation",
            ),
        ] {
            let error = emit("", members).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }
}
