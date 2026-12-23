/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::emit::overload::overload_resolution_algorithm;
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

impl<'a> Bindings<'_, 'a> {
    pub(super) fn overloaded_member(
        &self,
        receiver: &resolve::Interface<'a>,
        usage: &MemberUse<'a>,
        output: &mut Interface<'a>,
        imports: &mut Imports,
        functions: &mut IndexSet<String>,
    ) -> Result<bool, String> {
        let Some((key, _)) = usage.member.kind.overload() else {
            return Ok(false);
        };
        let constructor = key.name.is_none();
        let name = key.name.unwrap_or(receiver.name);
        let is_static = key.is_static;
        let group: Vec<_> = receiver
            .members
            .iter()
            .filter(|item| item.member.kind.overload().is_some_and(|(other, _)| other == key))
            .collect();
        if group.len() <= 1 {
            return Ok(false);
        }
        if !std::ptr::eq(usage, group[0]) {
            return Ok(true);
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
                    "CreatesPromise",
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
            let creates_promise = attributes.contains("CreatesPromise");
            if creates_promise && constructor {
                return Err("[CreatesPromise] requires a promise-returning operation".into());
            }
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
                self.mapper.parameter(parameter)?;
                if !locals.insert(local_name(&parameter.name)) {
                    return Err(format!("duplicate argument {} of overloaded {name}", parameter.name));
                }
            }
            overloads.push(Overload {
                method: method_name(attributes, name)?,
                parameters,
                return_type,
                creates_promise,
            });
        }

        let mut calls = Vec::new();
        let mut operations = Vec::new();
        for (member, overload) in group.iter().zip(&overloads) {
            let arguments = native_arguments(self.model, &overloads, overload, target.is_instance() && !constructor)?;
            let method = Path::new(format!("Implementation::{}", overload.method));
            let brands = branded_arguments(self.model, overload.parameters)?;
            if let Some(return_type) = overload.return_type {
                let result = self.result(receiver, member, return_type, imports)?;
                operations.push(Operation::Method {
                    method,
                    arguments,
                    brands,
                    result,
                    ce_reactions: false,
                });
            } else {
                let arguments = Arguments::new([Expr::new("cx")].into_iter().chain(arguments));
                calls.push(rust! {r#"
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
                "#});
            }
        }
        let f: Vec<_> = overloads.iter().map(|overload| overload.parameters).collect();
        imports.conversions = true;
        if constructor {
            let dispatch = overload_resolution_algorithm(self.model, &self.mapper, &f, name, &calls)?;
            imports.errors |= dispatch.uses_errors;
            let dispatch = dispatch.body;
            let s = compute_the_effective_overload_set(&f, 0);
            let length = s.iter().map(|entry| entry.types.len()).min().unwrap();
            output.constructor = Some(Constructor::Overloaded { length, dispatch });
            return Ok(true);
        }

        let prefix = if is_static { "static_" } else { "" };
        let function = Ident::new(format!("{prefix}{}_function", stem(&rust_identifier(name))));
        imports.errors = true;
        let (native, length) = create_operation_function(
            &self.mapper,
            target,
            &function,
            &f,
            Source::default(),
            operations,
            promise.unwrap(),
        )?;
        output.add_native(functions, &function, native)?;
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
    fn creates_the_promise_after_selecting_and_converting_the_overload() {
        let module = emit(
            "dictionary Options {};",
            "[CreatesPromise, ImplementedAs=create] Promise<any> create(long image, optional Options options = {});
             [CreatesPromise, ImplementedAs=create_part] Promise<any> create(long image, long x, long y, optional Options options = {});",
        )
        .unwrap();
        let body = module.split_once("fn create_function(").unwrap().1;
        assert_eq!(body.matches("create_rejected_promise(").count(), 1);
        assert_eq!(body.matches("promise.to_js(cx)").count(), 4);
        let mut arms = body.split("let promise = crate::bindings::promise::create_promise(cx.vm(), cx.realm());");
        let prefix = arms.next().unwrap();
        assert!(prefix.find("match vm.argument_count()").unwrap() < prefix.find("let idl_options =").unwrap());
        let calls: Vec<_> = arms.map(|arm| arm.split_whitespace().collect::<String>()).collect();
        assert_eq!(calls.len(), 4);
        for (arm, method) in calls.iter().zip(["create", "create", "create_part", "create_part"]) {
            assert!(arm.starts_with(&format!(
                "Implementation::{method}(&implementation,cx,crate::bindings::world::StoredPromise::from(promise),idl_image,"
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
        assert!(module.contains("let result = Implementation::by_name(&implementation, cx, idl_name)"));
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
            (
                "[ImplementedAs=f, CreatesPromise] boolean f(long x); [ImplementedAs=g] boolean f(DOMString x);",
                "requires a promise-returning operation",
            ),
            (
                "[ImplementedAs=f, CreatesPromise] constructor(long x); [ImplementedAs=g] constructor(DOMString x);",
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
