/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::emit::member::operation_call;
use crate::emit::overload::overload_resolution_algorithm;
use crate::overloads::{Optionality, same_type, validate_overloads};

struct Overload<'a> {
    method: String,
    parameters: &'a [Argument],
    return_type: Option<&'a Type>,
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

impl<'a> Bindings<'_, 'a> {
    pub(super) fn overloaded_member(
        &self,
        receiver: &resolve::Interface<'a>,
        usage: &MemberUse<'a>,
        output: &mut Interface<'a>,
        imports: &mut Imports,
        functions: &mut IndexSet<String>,
    ) -> Result<bool, String> {
        let (name, constructor, is_static) = match &usage.member.kind {
            MemberKind::Constructor { .. } => (receiver.name, true, false),
            MemberKind::Operation {
                name: Some(name),
                special: None,
                is_static,
                ..
            } => (name.as_str(), false, *is_static),
            _ => return Ok(false),
        };
        let mut group: Vec<_> = receiver
            .members
            .iter()
            .filter(|member| match &member.member.kind {
                MemberKind::Constructor { .. } => constructor,
                MemberKind::Operation {
                    name: Some(other),
                    special: None,
                    is_static: other_static,
                    ..
                } => !constructor && *other_static == is_static && other == name,
                _ => false,
            })
            .collect();
        if group.len() <= 1 {
            return Ok(false);
        }
        let first = group[0];
        group.retain(|member| !member.extended_attributes.contains("FIXME"));
        if group.is_empty() {
            return Ok(!std::ptr::eq(usage, first));
        }
        if !std::ptr::eq(usage, group[0]) {
            return Ok(true);
        }
        if group.len() == 1 {
            return Ok(false);
        }

        let target = member_target(receiver, &usage.extended_attributes, name, is_static);
        let mut overloads = Vec::new();
        let mut promise = None;
        for member in &group {
            let attributes = &member.extended_attributes;
            check_attributes(
                attributes,
                &[
                    "ImplementedAs",
                    "SameObject",
                    "NewObject",
                    "ReturnsJSValue",
                    "Unscopable",
                    "NeedsCallerRealm",
                    "SecureContext",
                    "Experimental",
                    "Exposed",
                    "NavigatorCompatibilityMode",
                ],
            )?;
            if !attributes.contains("ImplementedAs") {
                return Err(format!("overload of {name} has no [ImplementedAs]"));
            }
            for attribute in [
                "NeedsCallerRealm",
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
                    arguments, return_type, ..
                } => {
                    let is_promise = matches!(&self.model.resolve_type(return_type).kind, TypeKind::Parameterized {name,..} if name == "Promise");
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
                self.mapper.parameter_for(receiver, parameter)?;
                if !locals.insert(local_name(&parameter.name)) {
                    return Err(format!("duplicate argument {} of overloaded {name}", parameter.name));
                }
            }
            overloads.push(Overload {
                method: method_name(attributes, name)?,
                parameters,
                return_type,
            });
        }

        let mut calls = Vec::new();
        for (member, overload) in group.iter().zip(&overloads) {
            let arguments = native_arguments(self.model, &overloads, overload, target.is_instance() && !constructor)?;
            let method = Path::new(format!("Implementation::{}", overload.method));
            let brands = branded_arguments(self.model, overload.parameters)?;
            let call = if let Some(return_type) = overload.return_type {
                let result = self.result(receiver, member, return_type, imports)?;
                operation_call(target, &method, &arguments, &brands, result, false)
            } else {
                let arguments = Arguments::new([Expr::new("cx")].into_iter().chain(arguments));
                rust! {r#"
                    // 8. Let object be the result of internally creating a new object implementing I, with realm and NewTarget.
                    let prototype = interface::prototype_from_new_target(vm, new_target, INTERFACE_NAME)?;
                    let cx = crate::bindings::CallContext::new(vm, realm);

                    // 9. Perform the constructor steps of constructor with object as this and values as the argument values.
                    cx.with_brand(|cx| {
                        $brands
                        $method$arguments
                    })
                        .map(|implementation| (prototype, implementation))
                        .map_err(|exception| exception.throw_in_current_realm(cx.vm()))
                "#}
            };
            calls.push(call);
        }
        let f: Vec<_> = overloads.iter().map(|overload| overload.parameters).collect();
        let mut s = compute_the_effective_overload_set(&f, 0);
        // AD-HOC: URLPattern's two-argument constructors disagree about the optionality of input.
        if constructor
            && name == "URLPattern"
            && let [[input, base_url, _], [default_input, options]] = f.as_slice()
            && input.ty.is_named("URLPatternInput")
            && !input.optional
            && same_type(&input.ty, &default_input.ty)
            && default_input.optional
            && default_input.default_value.as_deref() == Some("{}")
            && base_url.ty.is_named("USVString")
            && options.ty.is_named("URLPatternOptions")
        {
            for entry in &mut s {
                if entry.types.len() == 2 && entry.callable == 1 {
                    entry.optionality_values[0] = Optionality::Required;
                }
            }
        }
        for size in 0..=s.iter().map(|entry| entry.types.len()).max().unwrap() {
            validate_overloads(self.model, &s, size)
                .map_err(|error| format!("{name} with {size} arguments: {error}"))?;
        }
        let dispatch = overload_resolution_algorithm(self.model, &self.mapper, &f, name, &calls)?;
        imports.conversions = true;
        imports.errors |= dispatch.uses_errors;
        let dispatch = dispatch.body;
        if constructor {
            let length = s.iter().map(|entry| entry.types.len()).min().unwrap();
            output.constructor = Some(Constructor::Overloaded { length, dispatch });
            return Ok(true);
        }

        let prefix = if is_static { "static_" } else { "" };
        let function = Ident::new(format!("{prefix}{}_function", stem(&rust_identifier(name))));
        let (native, length) =
            create_operation_function(target, &function, &f, Operation::Method(dispatch), promise.unwrap());
        if !functions.insert(function.to_string()) {
            return Err(format!("duplicate function {function}"));
        }
        if functions.len() > 1 {
            output.natives.line(0);
        }
        output.natives.append(&native);
        output.properties.push(Property::Operation {
            is_static,
            exposure: Exposure::new(&receiver.extended_attributes, &usage.extended_attributes)?,
            name,
            function,
            length,
        });
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::interface::interface;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    fn emit(declarations: &str, members: &str) -> Result<String, String> {
        let modules = [Module::parse(SourceFile {
            path: "DOM/A.idl".to_owned(),
            text: format!("{declarations} [Exposed=Window, ImplementedIn=Rust] interface A {{ {members} }};"),
        })?];
        let model = Model::resolve(&modules)?;
        let output = Bindings::new(&model).interface("A")?;
        Ok(interface(&output).into_string())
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
                "[ImplementedAs=f] undefined f(long x); [ImplementedAs=f] undefined f(DOMString x);",
                "one required parameter",
            ),
            (
                "[ImplementedAs=f] undefined f(long x); [ImplementedAs=g, SecureContext] undefined f(DOMString x);",
                "different [SecureContext]",
            ),
            (
                "[ImplementedAs=f] boolean f(long x); [ImplementedAs=g] Promise<any> f(DOMString x);",
                "return a promise",
            ),
        ] {
            let error = emit("", members).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }
}
