/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::overloads::same_type;

struct Overload<'a> {
    method: String,
    parameters: &'a [Argument],
    return_type: Option<&'a Type>,
    creates_promise: bool,
}

fn same_parameter(model: &Model<'_>, a: &Argument, b: &Argument) -> bool {
    a.name == b.name
        && a.optional == b.optional
        && a.variadic == b.variadic
        && a.default_value == b.default_value
        && a.extended_attributes.0.len() == b.extended_attributes.0.len()
        && a.extended_attributes
            .0
            .iter()
            .all(|attribute| b.extended_attributes.get(&attribute.name) == Some(&attribute.value))
        && same_type(&model.resolve_type(&a.ty), &model.resolve_type(&b.ty))
}

fn native_arguments(
    model: &Model<'_>,
    overloads: &[Overload<'_>],
    overload: &Overload<'_>,
    instance: bool,
) -> Result<Vec<Expr>, String> {
    let mut arguments: Vec<_> = overload
        .parameters
        .iter()
        .map(|parameter| Expr::new(local_name(&parameter.name)))
        .collect();
    let mut shared = overloads
        .iter()
        .filter(|other| other.method == overload.method && !std::ptr::eq(*other, overload));
    let Some(other) = shared.next() else {
        return Ok(arguments);
    };

    let method = &overload.method;
    if overload.creates_promise != other.creates_promise {
        return Err(format!("overloads sharing {method} disagree on [CreatesPromise]"));
    }
    let invalid = || format!("overloads sharing {method} must differ by one required parameter");
    if !instance || shared.next().is_some() {
        return Err(invalid());
    }
    let (Some(a), Some(b)) = (overload.return_type, other.return_type) else {
        return Err(invalid());
    };
    if !same_type(&model.resolve_type(a), &model.resolve_type(b)) {
        return Err(invalid());
    }

    let shorter = overload.parameters.len() < other.parameters.len();
    let (short, long) = if shorter {
        (overload.parameters, other.parameters)
    } else {
        (other.parameters, overload.parameters)
    };
    if long.len() != short.len() + 1 {
        return Err(invalid());
    }
    let mut omitted = (0..long.len()).filter(|&i| {
        !long[i].optional
            && !long[i].variadic
            && long[..i]
                .iter()
                .chain(&long[i + 1..])
                .zip(short)
                .all(|(a, b)| same_parameter(model, a, b))
    });
    let index = omitted.next().ok_or_else(invalid)?;
    if omitted.next().is_some() {
        return Err(invalid());
    }
    if shorter {
        arguments.insert(index, Expr::new("None"));
    } else {
        arguments[index] = Expr::new(format!("Some({})", arguments[index]));
    }
    Ok(arguments)
}

impl<'a> Bindings<'a> {
    pub(super) fn operation(&self, usage: &MemberUse<'a>, output: &mut Interface<'a>) -> Result<(), String> {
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
        let mut group = if let Some((key, _)) = usage.member.kind.overload() {
            receiver
                .members
                .iter()
                .filter(|item| item.member.kind.overload().is_some_and(|(other, _)| other == key))
                .collect::<Vec<_>>()
        } else {
            vec![usage]
        };
        if !std::ptr::eq(usage, group[0]) {
            return Ok(());
        }

        group.retain(|member| !member.extended_attributes.contains("FIXME"));
        let Some(&usage) = group.first() else {
            output.properties.push(Property::UnimplementedOperation { name });
            return Ok(());
        };

        let target = member_target(receiver, &usage.extended_attributes, name, is_static);
        let mut overloads = Vec::new();
        let mut promise = None;
        for member in &group {
            let attributes = &member.extended_attributes;
            let creates_promise = attributes.contains("CreatesPromise");
            if constructor {
                if creates_promise {
                    return Err("[CreatesPromise] requires a promise-returning operation".into());
                }
                check_attributes(attributes, &["ImplementedAs"])?;
            } else if attributes.contains("Default") {
                check_attributes(attributes, &["Default", "Unscopable"])?;
            } else {
                check_attributes(
                    attributes,
                    &[
                        "ImplementedAs",
                        "SameObject",
                        "CreatesPromise",
                        "DirectGetter",
                        "Unscopable",
                        "LegacyUnforgeable",
                        "CEReactions",
                        "NewObject",
                        "ReturnsJSValue",
                        "ReturnsValuesOfOtherWorlds",
                        "NeedsCallerRealm",
                        "SecureContext",
                        "Experimental",
                        "Exposed",
                        "NavigatorCompatibilityMode",
                    ],
                )?;
            }
            if attributes.contains("DirectGetter")
                && (group.len() != 1
                    || is_static
                    || attributes.contains("LegacyUnforgeable")
                    || !matches!(&member.member.kind, MemberKind::Operation { arguments, .. } if arguments.is_empty()))
            {
                return Err(format!(
                    "[DirectGetter] requires one regular zero-argument operation on {name}"
                ));
            }
            if group.len() > 1 && !attributes.contains("ImplementedAs") {
                return Err(format!("overload of {name} has no [ImplementedAs]"));
            }
            for attribute in [
                "LegacyUnforgeable",
                "NeedsCallerRealm",
                "ReturnsValuesOfOtherWorlds",
                "Exposed",
                "SecureContext",
                "Experimental",
                "NavigatorCompatibilityMode",
            ] {
                if attributes.get(attribute) != usage.extended_attributes.get(attribute) {
                    return Err(format!("overloads of {name} have different [{attribute}]"));
                }
            }
            let (parameters, return_type) = match &member.member.kind {
                MemberKind::Operation {
                    arguments,
                    return_type,
                    special,
                    ..
                } => {
                    let ty = self.model.resolve_type(return_type);
                    if attributes.contains("Default")
                        && (name != "toJSON"
                            || is_static
                            || special.is_some()
                            || !arguments.is_empty()
                            || ty.nullable
                            || !ty.is_named("object"))
                    {
                        return Err("invalid [Default] operation".into());
                    }
                    let is_promise = matches!(&ty.kind, TypeKind::Parameterized {name,..} if name == "Promise");
                    if is_promise && attributes.contains("CEReactions") {
                        return Err("promise-returning operation with [CEReactions]".into());
                    }
                    if promise
                        .replace(is_promise)
                        .is_some_and(|previous| previous != is_promise)
                    {
                        return Err(format!("only some overloads of {name} return a promise"));
                    }
                    (arguments.as_slice(), Some(return_type))
                }
                MemberKind::Constructor { arguments } => (arguments.as_slice(), None),
                _ => unreachable!(),
            };
            let mut locals = IndexSet::new();
            for parameter in parameters {
                if !locals.insert(local_name(&parameter.name)) {
                    return Err(format!("duplicate argument {} of {name}", parameter.name));
                }
            }
            overloads.push(Overload {
                method: method_name(attributes, if constructor { "construct" } else { name })?,
                parameters,
                return_type,
                creates_promise,
            });
        }

        let mut operations = Vec::new();
        for (member, overload) in group.iter().zip(&overloads) {
            if member.extended_attributes.contains("Default") {
                operations.push(Operation::DefaultToJson);
                continue;
            }
            let arguments = native_arguments(self.model, &overloads, overload, target.is_instance() && !constructor)?;
            let method = Path::new(format!("Implementation::{}", overload.method));
            let brands = branded_arguments(self.model, overload.parameters)?;
            if let Some(return_type) = overload.return_type {
                let result = self.result(receiver, member, return_type)?;
                operations.push(Operation::Method {
                    method,
                    arguments,
                    brands,
                    result,
                    ce_reactions: member.extended_attributes.contains("CEReactions"),
                });
            } else {
                output.constructors.push(Constructor {
                    parameters: overload.parameters,
                    method,
                    arguments,
                    brands,
                });
            }
        }
        if constructor {
            return Ok(());
        }

        let f: Vec<_> = overloads.iter().map(|overload| overload.parameters).collect();
        let prefix = if is_static { "static_" } else { "" };
        let function = Ident::new(format!("{prefix}{}_function", stem(&rust_identifier(name))));
        let target = if group.len() == 1
            && promise == Some(false)
            && collections::property_key(self.model, usage) != Some(collections::PropertyKey::Indexed)
        {
            output.host_entry(target, &usage.extended_attributes, &function, &function, "Operation")
        } else {
            target
        };
        let (native, length) =
            create_operation_function(&self.mapper, target, &function, &f, operations, promise.unwrap())?;
        output.add_native(&function, native)?;
        if usage.extended_attributes.contains("Default") {
            output.add_native(&Ident::new("default_to_json"), self.default_to_json(receiver)?)?;
        }
        output.properties.push(Property::Operation {
            is_static,
            returns_values_of_other_worlds: usage.extended_attributes.contains("ReturnsValuesOfOtherWorlds"),
            layout: layout::property_layout(self.model, receiver, usage)?,
            name,
            function,
            length,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    fn emit(declarations: &str, members: &str) -> Result<String, String> {
        let modules = [Module::parse(SourceFile {
            path: "DOM/A.idl".to_owned(),
            text: format!("{declarations} [Exposed=Window, ImplementedIn=Rust] interface A {{ {members} }};"),
        })?];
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
    fn shared_methods_distinguish_omission_from_conversion() {
        let module = emit(
            "dictionary Options {}; callback Grant = undefined();",
            "[ImplementedAs=request] Promise<any> request(DOMString name, Grant callback);
             [ImplementedAs=request] Promise<any> request(DOMString name, Options options, Grant callback);
             [ImplementedAs=move_to_directory] Promise<undefined> move(unsigned long parent);
             [ImplementedAs=move_to_directory] Promise<undefined> move(unsigned long parent, USVString name);",
        )
        .unwrap();
        let calls = module.split_whitespace().collect::<String>().replace(",)", ")");
        assert!(calls.contains("Implementation::request(&implementation,cx,idl_name,None,idl_callback)"));
        assert!(calls.contains("Implementation::request(&implementation,cx,idl_name,Some(idl_options),idl_callback)"));
        assert!(calls.contains("Implementation::move_to_directory(&implementation,cx,idl_parent,None)"));
        assert!(calls.contains("Implementation::move_to_directory(&implementation,cx,idl_parent,Some(idl_name))"));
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
                "[ImplementedAs=f] undefined f(long x); [ImplementedAs=f] undefined f(DOMString x);",
                "one required parameter",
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
            (
                "[ImplementedAs=f, CreatesPromise] Promise<any> f(long x); [ImplementedAs=f] Promise<any> f(long x, long y);",
                "disagree on [CreatesPromise]",
            ),
        ] {
            let error = emit("", members).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }
}
