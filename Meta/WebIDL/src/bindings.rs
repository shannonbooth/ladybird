/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub(crate) mod collections;
mod json;
pub(crate) mod layout;
mod overload;
mod reflection;

use indexmap::IndexSet;

use crate::emit::argument::{argument, branded_arguments, setter_value};
use crate::emit::interface::{Constructor, Exposure, Interface, Namespace, Property};
use crate::emit::member::{
    Getter, Operation, Setter, attribute_getter, attribute_setter, create_operation_function, operation_call,
};
use crate::emit::{Arguments, Expr, Ident, Path, Return, Source, Target, rust};
use crate::names::{implementation_path, local_name, module_name, rust_identifier, wrapper_host_class};
use crate::overloads::compute_the_effective_overload_set;
use crate::resolve::{self, MemberUse, Model};
use crate::syntax::{Argument, ExtendedAttributes, InterfaceKind, MemberKind, Type, TypeKind};
use crate::types::{RustType, TypeMapper, UseSite};

fn member_target<'a>(
    receiver: &resolve::Interface<'_>,
    attributes: &ExtendedAttributes,
    name: &'a str,
    is_static: bool,
) -> Target<'a> {
    if is_static || receiver.kind == InterfaceKind::Namespace {
        Target::Static(name)
    } else if attributes.contains("NeedsCallerRealm") {
        Target::InstanceInCallerRealm(name)
    } else {
        Target::Instance(name)
    }
}

fn check_attributes(attributes: &ExtendedAttributes, supported: &[&str]) -> Result<(), String> {
    for attribute in &attributes.0 {
        if !supported.contains(&attribute.name.as_str()) {
            return Err(format!("unsupported [{}]", attribute.name));
        }
    }
    Ok(())
}

fn method_name(attributes: &ExtendedAttributes, name: &str) -> Result<String, String> {
    let name = attributes.get("ImplementedAs").unwrap_or(name);
    if !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        || name == "_"
    {
        return Err(format!("invalid Rust method name {name:?}"));
    }
    Ok(rust_identifier(name))
}

fn stem(name: &str) -> &str {
    let name = name.strip_prefix("r#").unwrap_or(name);
    name.strip_suffix('_').unwrap_or(name)
}

fn arity_check(name: &str, required: usize) -> Source {
    let (error, details) = match required {
        0 => return Source::default(),
        1 => ("BadArgCountOne", format!("&[&{name:?}]")),
        _ => ("BadArgCountMany", format!("&[&{name:?}, &{required}]")),
    };
    let arguments = Arguments::new([
        Expr::new("ErrorKind::TypeError"),
        Expr::new(format!("ErrorType::{error}")),
        Expr::new(details),
    ]);
    rust! {r#"
        if vm.argument_count() < $required {
            return vm.throw_completion$arguments;
        }
    "#}
}

pub struct Bindings<'m, 'a> {
    pub model: &'m Model<'a>,
    pub mapper: TypeMapper<'m, 'a>,
    reflected_attributes: reflection::ReflectedAttributes<'m>,
}

#[derive(Default)]
struct Imports {
    conversions: bool,
    to_js: bool,
    errors: bool,
}

impl Imports {
    fn argument(&mut self, mapper: &TypeMapper<'_, '_>, ty: &Type) -> Result<(), String> {
        let ty = mapper.model.resolve_type(ty);
        let mut native = mapper.rust_type(&ty, UseSite::Conversion)?;
        if ty.nullable
            && let RustType::Optional(inner) = native
        {
            native = *inner;
        }
        self.conversions |= !ty.is_named("any")
            && !matches!(
                native,
                RustType::Builtin("CallbackFunction" | "PromiseCallbackFunction" | "CallbackInterface")
                    | RustType::Exact(_)
                    | RustType::Definition { borrows_vm: true, .. }
            );
        Ok(())
    }

    fn emit(&self) -> Source {
        let mut imports = Source::default();
        match (self.conversions, self.to_js) {
            (true, true) => imports.append(&rust!("use crate::bindings::conversions::{self, ToJs};")),
            (true, false) => imports.append(&rust!("use crate::bindings::conversions;")),
            (false, true) => imports.append(&rust!("use crate::bindings::conversions::ToJs;")),
            _ => {}
        }
        if self.errors {
            imports.append(&rust!("use libjs_rust::api::{ErrorKind, ErrorType};"));
        }
        imports
    }
}

impl<'m, 'a> Bindings<'m, 'a> {
    pub fn new(model: &'m Model<'a>) -> Self {
        Self {
            model,
            mapper: TypeMapper::new(model),
            reflected_attributes: reflection::ReflectedAttributes::collect(model),
        }
    }

    pub fn reflected_attributes(&self) -> Result<Source, String> {
        self.reflected_attributes.emit(self.model)
    }

    fn result(
        &self,
        receiver: &resolve::Interface<'_>,
        usage: &MemberUse<'_>,
        ty: &Type,
        imports: &mut Imports,
    ) -> Result<Return, String> {
        let native = self.mapper.result(receiver, usage)?;
        let ty = self.model.resolve_type(ty);
        if matches!(&ty.kind, TypeKind::Parameterized { name, .. } if name == "Promise") {
            if ty.nullable {
                return Err("nullable promise".into());
            }
            if usage.extended_attributes.contains("CreatesPromise") {
                imports.to_js = true;
                return Ok(Return::CreatesPromise);
            }
            return Ok(Return::Promise);
        }
        if usage.extended_attributes.contains("ReturnsJSValue") {
            return Ok(if matches!(native, crate::types::RustType::Builtin("Value<'w>")) {
                Return::Branded
            } else {
                Return::Value
            });
        }
        if ty.is_named("undefined") {
            return Ok(Return::Undefined);
        }
        if ty.is_named("any") || ty.is_named("object") {
            return Ok(Return::Branded);
        }
        if ty.nullable || ty.is_named("WindowProxy") || !matches!(ty.kind, TypeKind::Named(_)) {
            imports.conversions = true;
            let conversion = crate::emit::declarations::to_js(&self.mapper, &ty, &Expr::new("result"))?;
            return Ok(Return::Custom(conversion));
        }
        imports.to_js = true;
        Ok(Return::Convert)
    }

    fn arguments(
        &self,
        receiver: &resolve::Interface<'_>,
        name: &str,
        parameters: &[Argument],
        imports: &mut Imports,
    ) -> Result<(Source, Vec<Expr>, usize), String> {
        let s = compute_the_effective_overload_set(&[parameters], 0);
        let length = s.iter().map(|entry| entry.types.len()).min().unwrap();
        imports.errors |= length != 0;
        let mut conversions = arity_check(name, length);
        let mut arguments = Vec::new();
        let mut locals = IndexSet::new();
        for (index, parameter) in parameters.iter().enumerate() {
            let native = self.mapper.parameter_for(receiver, parameter)?;
            let local = local_name(&parameter.name);
            if !locals.insert(local.clone()) {
                return Err(format!("duplicate argument local {local}"));
            }
            if let RustType::DomNode { class } = native {
                let name = crate::emit::Literal(&class);
                let node_class = Ident::new(&class);
                let id = Ident::new(&local);
                conversions.append(&rust! {r#"
                    // 1. Let V be args[i].
                    let v = vm.argument($index);
                    // 5. Otherwise, append to values the result of converting V to IDL type type.
                    let $id = crate::bindings::dom_node::to_dom_node(
                        vm,
                        v,
                        libweb_rust::dom::node_class::NodeClassId::$node_class,
                        $name,
                    )?;
                "#});
            } else {
                imports.argument(&self.mapper, &parameter.ty)?;
                conversions.append(&argument(self.model, &self.mapper, parameter, index)?);
            }
            arguments.push(Expr::new(local));
        }
        Ok((conversions, arguments, length))
    }

    pub fn interface(&self, name: &str) -> Result<Interface<'a>, String> {
        let receiver = self
            .model
            .interfaces
            .get(name)
            .ok_or_else(|| format!("unknown interface {name}"))?;
        let location = receiver
            .definition
            .source
            .location(receiver.definition.declaration.span.start);
        if !receiver.implemented_in_rust() {
            return Err(format!("{location}: {name} is not implemented in Rust"));
        }
        if !matches!(receiver.kind, InterfaceKind::Interface | InterfaceKind::Namespace) {
            return Err(format!("{location}: {name}: unsupported {:?}", receiver.kind));
        }
        let interface_attributes: &[&str] = if receiver.kind == InterfaceKind::Namespace {
            &["ImplementedIn", "Exposed", "WithInitializer"]
        } else {
            &[
                "ImplementedIn",
                "Exposed",
                "SecureContext",
                "Experimental",
                "NavigatorCompatibilityMode",
                // The shared registries still own exposure, serialization and wrapper identity.
                "Serializable",
                "Transferable",
                "NotSharedAcrossWorlds",
                "LegacyNamespace",
                "LegacyWindowAlias",
                "LegacyNoInterfaceObject",
                "LegacyUnenumerableNamedProperties",
                "LegacyOverrideBuiltIns",
                "DefinesAsyncIteratorReturn",
            ]
        };
        check_attributes(&receiver.extended_attributes, interface_attributes)
            .map_err(|error| format!("{location}: {name}: {error}"))?;
        let mut output = Interface {
            name: receiver.name,
            qualified_name: receiver.qualified_name(),
            namespace: (receiver.kind == InterfaceKind::Namespace).then_some(Namespace {
                with_initializer: receiver.extended_attributes.contains("WithInitializer"),
            }),
            module: Ident::new(module_name(name)),
            id: receiver.id.unwrap(),
            wrapper: Ident::new(wrapper_host_class(name)),
            implementation: Path::new(implementation_path(name, &receiver.definition.source.path)),
            inheritance: crate::inheritance::inheritance(self.model, receiver)
                .map_err(|error| format!("{location}: {name}: {error}"))?,
            layout: layout::layout(self.model, receiver)?,
            collections: Default::default(),
            imports: Source::default(),
            natives: Source::default(),
            properties: Vec::new(),
            constructor: None,
        };
        let mut imports = Imports::default();
        let mut functions = IndexSet::new();
        for usage in &receiver.members {
            self.member(receiver, usage, &mut output, &mut imports, &mut functions)
                .map_err(|error| {
                    let source = usage.origin.source;
                    let span = usage.member.span;
                    let location = source.location(span.start);
                    format!("{location}: {name}: {error} in {}", &source.text[span.start..span.end])
                })?;
        }
        self.collections(receiver, &mut output, &mut imports, &mut functions)?;
        if receiver.name == "CSSStyleProperties" {
            output.natives.line(0);
            output.natives.append(&crate::emit::member::css_property_accessors());
        }
        if output.layout.location {
            if !functions.contains("href_setter") || !functions.contains("replace_function") {
                return Err("Location lacks a cross-origin property callback".into());
            }
            output.natives.line(0);
            output.natives.append(&rust! {r#"
                pub(crate) fn cross_origin_function(
                    identifier: &str,
                    kind: SecurityCheckType,
                ) -> libjs_rust::api::RawNativeFunctionPointer {
                    match (identifier, kind) {
                        ("href", SecurityCheckType::Setter) => web_native!(href_setter),
                        ("replace", SecurityCheckType::Method) => web_native!(replace_function),
                        _ => unreachable!("{identifier} is no cross-origin property of a Location"),
                    }
                }
            "#});
        }
        output.imports = imports.emit();
        Ok(output)
    }

    fn member(
        &self,
        receiver: &resolve::Interface<'a>,
        usage: &MemberUse<'a>,
        output: &mut Interface<'a>,
        imports: &mut Imports,
        functions: &mut IndexSet<String>,
    ) -> Result<(), String> {
        let attributes = &usage.extended_attributes;
        if self.overloaded_member(receiver, usage, output, imports, functions)? {
            return Ok(());
        }
        match &usage.member.kind {
            MemberKind::Constant { name, ty, value } => {
                check_attributes(attributes, &[])?;
                let TypeKind::Named(ty) = self.model.resolve_type(ty).kind else {
                    return Err("unsupported constant type".into());
                };
                let value = crate::integer::integer_value(&ty, value)?;
                output.properties.push(Property::Constant { name, value });
            }
            MemberKind::Attribute {
                name, is_static: false, ..
            } if attributes.contains("Reflect") => {
                let number = self.reflected_attributes.number(receiver, name)?;
                output.properties.push(Property::Reflected { number });
            }
            MemberKind::Attribute {
                name, is_static: false, ..
            } if attributes.contains("FIXME") => {
                check_attributes(
                    attributes,
                    &["FIXME", "SameObject", "NewObject", "Exposed", "SecureContext"],
                )?;
                output.properties.push(Property::UnimplementedAttribute { name });
            }
            MemberKind::Operation {
                name: Some(name),
                is_static: false,
                ..
            } if attributes.contains("FIXME") => {
                check_attributes(attributes, &["FIXME", "NewObject", "Exposed", "SecureContext"])?;
                output.properties.push(Property::UnimplementedOperation { name });
            }
            MemberKind::Constructor { arguments } => {
                check_attributes(attributes, &[])?;
                if output.constructor.is_some() {
                    return Err("overloaded constructor".into());
                }
                let brands = branded_arguments(self.model, arguments)?;
                let (conversions, arguments, length) = self.arguments(receiver, receiver.name, arguments, imports)?;
                output.constructor = Some(Constructor::Single {
                    brands,
                    method: Ident::new("construct"),
                    conversions,
                    arguments,
                    length,
                });
            }
            MemberKind::Attribute {
                name,
                ty,
                readonly,
                inherit,
                is_static,
                stringifier: _,
            } => {
                check_attributes(
                    attributes,
                    &[
                        "ImplementedAs",
                        "SameObject",
                        "NewObject",
                        "ReturnsJSValue",
                        "NeedsCallerRealm",
                        "SecureContext",
                        "Experimental",
                        "Exposed",
                        "NavigatorCompatibilityMode",
                        "AttributeCallbackName",
                        "Unscopable",
                        "LegacyUnforgeable",
                        "DirectGetter",
                        "CachedAccessor",
                        "CachedAttribute",
                        "LegacyLenientSetter",
                        "LegacyLenientThis",
                        "PutForwards",
                        "Replaceable",
                        "Clamp",
                        "EnforceRange",
                        "LegacyNullToEmptyString",
                        "CEReactions",
                    ],
                )?;
                let target = member_target(receiver, attributes, name, *is_static);
                let target = if let Some(value) = attributes.get("LegacyLenientThis") {
                    if !value.is_empty() || !target.is_instance() {
                        return Err("[LegacyLenientThis] takes no arguments and requires a regular attribute".into());
                    }
                    Target::LegacyLenientThis {
                        name,
                        needs_caller_realm: attributes.contains("NeedsCallerRealm"),
                    }
                } else {
                    target
                };
                let method = method_name(attributes, name)?;
                if !target.is_instance() && !*readonly {
                    return Err("writable static attribute".into());
                }
                let identifier = rust_identifier(name);
                let callback = attributes
                    .get("AttributeCallbackName")
                    .unwrap_or_else(|| stem(&identifier));
                if !callback.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    || !callback.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                {
                    return Err(format!("invalid attribute callback name {callback:?}"));
                }
                let getter = Ident::new(format!("{callback}_getter"));
                if self.model.resolve_type(ty).is_event_handler() {
                    if *readonly || !name.starts_with("on") {
                        return Err("invalid event handler attribute".into());
                    }
                    check_attributes(
                        attributes,
                        &[
                            "ImplementedAs",
                            "SecureContext",
                            "Experimental",
                            "Exposed",
                            "LegacyLenientThis",
                        ],
                    )?;
                    let setter = Ident::new(format!("{callback}_setter"));
                    let custom = attributes
                        .contains("ImplementedAs")
                        .then(|| Path::new(format!("Implementation::{method}")));
                    output.add_native(
                        functions,
                        &getter,
                        attribute_getter(target, &getter, Getter::EventHandler),
                    )?;
                    output.add_native(
                        functions,
                        &setter,
                        attribute_setter(target, &setter, Setter::EventHandler(custom)),
                    )?;
                    output.properties.push(Property::Attribute {
                        is_static: *is_static,
                        exposure: Exposure::new(&receiver.extended_attributes, attributes)?,
                        name,
                        getter,
                        setter: Some(setter),
                    });
                    return Ok(());
                }
                let result = self.result(receiver, usage, ty, imports)?;
                let implementation = if *inherit {
                    self.inherited_getter(receiver, name, result)?
                } else {
                    Getter::Method(Path::new(format!("Implementation::{method}")), result)
                };
                output.add_native(functions, &getter, attribute_getter(target, &getter, implementation))?;
                let setter = if attributes.contains("Replaceable") || attributes.contains("LegacyLenientSetter") {
                    if !*readonly || !target.is_instance() {
                        return Err(
                            "[Replaceable] and [LegacyLenientSetter] require a read only regular attribute".into(),
                        );
                    }
                    if attributes.contains("PutForwards")
                        || (attributes.contains("Replaceable") && attributes.contains("LegacyLenientSetter"))
                    {
                        return Err("conflicting read only attribute setters".into());
                    }
                    let (attribute, implementation) = if attributes.contains("Replaceable") {
                        ("Replaceable", Setter::Replaceable)
                    } else {
                        ("LegacyLenientSetter", Setter::LegacyLenientSetter)
                    };
                    if attributes.get(attribute) != Some("") {
                        return Err(format!("[{attribute}] takes no arguments"));
                    }
                    let setter = Ident::new(format!("{callback}_setter"));
                    output.add_native(functions, &setter, attribute_setter(target, &setter, implementation))?;
                    Some(setter)
                } else if let Some(forward_id) = attributes.get("PutForwards") {
                    let ty = self.model.resolve_type(ty);
                    let TypeKind::Named(target_name) = &ty.kind else {
                        return Err("expected interface type for [PutForwards]".into());
                    };
                    let Some(forward) = self.model.interfaces.get(target_name.as_str()) else {
                        return Err(format!("unknown [PutForwards] interface {target_name}"));
                    };
                    if !*readonly
                        || !target.is_instance()
                        || !self.model.inheritance_stack(forward).iter().any(|base| {
                            base.members.iter().any(|usage| {
                                matches!(&usage.member.kind,
                            MemberKind::Attribute {name, is_static: false, ..} if name == forward_id)
                            })
                        })
                    {
                        return Err(format!("invalid [PutForwards] target {target_name}.{forward_id}"));
                    }
                    imports.errors = true;
                    let setter = Ident::new(format!("{callback}_setter"));
                    output.add_native(
                        functions,
                        &setter,
                        attribute_setter(target, &setter, Setter::PutForwards(forward_id.to_owned())),
                    )?;
                    Some(setter)
                } else if *readonly {
                    None
                } else {
                    self.mapper.setter(ty)?;
                    let value = self.model.resolve_type(ty);
                    let brand = if value.is_named("any") {
                        rust! {r#"
                            // SAFETY: The first argument belongs to the world of the current native call.
                            let idl_value = unsafe { cx.argument_unchecked(idl_value) };
                        "#}
                    } else {
                        Source::default()
                    };
                    imports.argument(&self.mapper, ty)?;
                    let conversion = setter_value(self.model, &self.mapper, ty, attributes, name)?;
                    let setter = Ident::new(format!("{callback}_setter"));
                    let path = Path::new(format!("Implementation::set_{}", stem(&method)));
                    output.add_native(
                        functions,
                        &setter,
                        attribute_setter(
                            target,
                            &setter,
                            Setter::Method {
                                method: path,
                                conversion,
                                brand,
                                ce_reactions: attributes.contains("CEReactions"),
                            },
                        ),
                    )?;
                    Some(setter)
                };
                output.properties.push(Property::Attribute {
                    is_static: *is_static,
                    exposure: Exposure::new(&receiver.extended_attributes, attributes)?,
                    name,
                    getter,
                    setter,
                });
            }
            MemberKind::Operation {
                name: Some(name),
                is_static: false,
                special: None,
                arguments,
                return_type,
            } if attributes.contains("Default") => {
                check_attributes(attributes, &["Default", "Unscopable"])?;
                let return_type = self.model.resolve_type(return_type);
                if name != "toJSON" || !arguments.is_empty() || return_type.nullable || !return_type.is_named("object")
                {
                    return Err("invalid [Default] operation".into());
                }
                let function = Ident::new("to_json_function");
                let (native, length) = create_operation_function(
                    Target::Instance(name),
                    &function,
                    &[arguments],
                    Operation::DefaultToJson,
                    false,
                );
                output.add_native(functions, &function, native)?;
                output.add_native(
                    functions,
                    &Ident::new("default_to_json"),
                    self.default_to_json(receiver)?,
                )?;
                output.properties.push(Property::Operation {
                    is_static: false,
                    exposure: Exposure::default(),
                    name,
                    function,
                    length,
                });
            }
            MemberKind::Operation { special: None, .. } => {
                self.operation(receiver, usage, output, imports, functions)?;
            }
            MemberKind::Stringifier
            | MemberKind::Maplike { .. }
            | MemberKind::Setlike { .. }
            | MemberKind::Iterable { .. }
            | MemberKind::AsyncIterable { .. }
            | MemberKind::Operation { special: Some(_), .. } => {}
        }
        Ok(())
    }

    // https://webidl.spec.whatwg.org/#dfn-inherit-getter
    fn inherited_getter(
        &self,
        receiver: &resolve::Interface<'a>,
        name: &str,
        result: Return,
    ) -> Result<Getter, String> {
        let mut path = "Implementation".to_owned();
        let mut object = "&*implementation".to_owned();
        for base in self.model.inheritance_stack(receiver).into_iter().skip(1) {
            let parent = implementation_path(base.name, &base.definition.source.path);
            object = format!("<{path} as interface::Inherits<{parent}>>::parent({object})");
            if let Some(usage) = base.members.iter().find(|usage| {
                matches!(&usage.member.kind, MemberKind::Attribute {name: id, inherit: false, is_static: false, ..} if id == name)
            }) {
                let method = method_name(&usage.extended_attributes, name)?;
                return Ok(Getter::Inherited(Expr::new(object), Path::new(format!("{parent}::{method}")), result));
            }
            path = parent;
        }
        Err(format!("no inherited getter for {name}"))
    }

    fn operation(
        &self,
        receiver: &resolve::Interface<'a>,
        usage: &MemberUse<'a>,
        output: &mut Interface<'a>,
        imports: &mut Imports,
        functions: &mut IndexSet<String>,
    ) -> Result<(), String> {
        let attributes = &usage.extended_attributes;
        let MemberKind::Operation {
            name: Some(name),
            return_type,
            arguments,
            is_static,
            ..
        } = &usage.member.kind
        else {
            return Err("expected named operation".into());
        };
        check_attributes(
            attributes,
            &[
                "ImplementedAs",
                "SameObject",
                "CreatesPromise",
                "Unscopable",
                "LegacyUnforgeable",
                "CEReactions",
                "NewObject",
                "ReturnsJSValue",
                "NeedsCallerRealm",
                "SecureContext",
                "Experimental",
                "Exposed",
                "NavigatorCompatibilityMode",
            ],
        )?;
        let target = member_target(receiver, attributes, name, *is_static);
        let method = method_name(attributes, name)?;
        let path = Path::new(format!("Implementation::{method}"));
        let prefix = if *is_static { "static_" } else { "" };
        let function = Ident::new(format!("{prefix}{}_function", stem(&rust_identifier(name))));
        let result = self.result(receiver, usage, return_type, imports)?;
        let (mut body, values, _) = self.arguments(receiver, name, arguments, imports)?;
        let brands = branded_arguments(self.model, arguments)?;
        let promise = matches!(&self.model.resolve_type(return_type).kind, TypeKind::Parameterized {name,..} if name == "Promise");
        let ce_reactions = attributes.contains("CEReactions");
        if promise && ce_reactions {
            return Err("promise-returning operation with [CEReactions]".into());
        }
        body.append(&operation_call(target, &path, &values, &brands, result, ce_reactions));
        let (native, length) =
            create_operation_function(target, &function, &[arguments], Operation::Method(body), promise);
        output.add_native(functions, &function, native)?;
        output.properties.push(Property::Operation {
            is_static: *is_static,
            exposure: Exposure::new(&receiver.extended_attributes, attributes)?,
            name,
            function,
            length,
        });
        Ok(())
    }
}

impl Interface<'_> {
    fn add_native(&mut self, functions: &mut IndexSet<String>, function: &Ident, source: Source) -> Result<(), String> {
        if !functions.insert(function.to_string()) {
            return Err(format!("overloaded or duplicate function {function}"));
        }
        if functions.len() > 1 {
            self.natives.line(0);
        }
        self.natives.append(&source);
        Ok(())
    }
}
