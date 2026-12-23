/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Arguments, Expr, Ident, Source, rust};
use crate::names::{enumeration_variant, local_name, module_name};
use crate::resolve::Model;
use crate::syntax::{Argument, DeclarationKind, ExtendedAttributes, MemberKind, Type, TypeKind};
use crate::types::{RustType, TypeMapper, UseSite};

pub(super) struct Conversion {
    pub(super) function: Expr,
    pub(super) arguments: Arguments,
}

pub(super) fn conversion(
    mapper: &TypeMapper<'_, '_>,
    ty: &Type,
    attributes: &ExtendedAttributes,
    identifier: &str,
    value: &Ident,
) -> Result<Conversion, String> {
    let has = |name| ty.extended_attributes.contains(name) || attributes.contains(name);
    let mut native = mapper.rust_type(ty, UseSite::Conversion)?;
    if ty.nullable
        && let RustType::Optional(inner) = native
    {
        native = *inner;
    }
    let name = match &ty.kind {
        TypeKind::Named(name) => name.as_str(),
        TypeKind::Union(_) => match native {
            RustType::Builtin(name) => name,
            _ => "union",
        },
        TypeKind::Parameterized { name, .. } => name.as_str(),
    };
    if has("LegacyNullToEmptyString") && (ty.nullable || name != "DOMString") {
        return Err(format!(
            "[LegacyNullToEmptyString] requires a non-nullable DOMString for {identifier}"
        ));
    }

    let mut args = vec![Expr::new("vm"), Expr::new(value.as_str())];
    let method = match name {
        "octet" | "short" | "unsigned short" | "long" | "unsigned long" | "long long" | "unsigned long long" => {
            let suffix = match (has("Clamp"), has("EnforceRange")) {
                (false, false) => "",
                (true, false) if matches!(name, "long long" | "unsigned short" | "unsigned long") => "_clamping",
                (false, true) if name != "short" => "_enforcing_range",
                _ => {
                    return Err(format!(
                        "unsupported integer conversion for {identifier} of type {name}"
                    ));
                }
            };
            format!("conversions::to_{}{suffix}", name.replace(' ', "_"))
        }
        _ if has("Clamp") || has("EnforceRange") => {
            return Err(format!("integer annotation on {identifier} of type {name}"));
        }
        "boolean" => {
            args.remove(0);
            "conversions::to_boolean".to_owned()
        }
        "float" | "double" => {
            args.push(Expr::new(format!("{identifier:?}")));
            format!("conversions::to_{name}")
        }
        "unrestricted float" => "conversions::to_unrestricted_float".to_owned(),
        "unrestricted double" => "conversions::to_unrestricted_double".to_owned(),
        "DOMString" if has("LegacyNullToEmptyString") => "conversions::to_dom_string_treating_null_as_empty".to_owned(),
        "DOMString" => "conversions::to_dom_string".to_owned(),
        "USVString" => "conversions::to_usv_string".to_owned(),
        "ByteString" => "conversions::to_byte_string".to_owned(),
        "any" => {
            args.remove(0);
            "libjs_rust::api::ThrowCompletionOr::<libjs_rust::api::Value>::Ok".to_owned()
        }
        "object" => "conversions::to_object".to_owned(),
        "Promise" => "conversions::to_promise".to_owned(),
        "sequence" | "FrozenArray" | "record" => {
            let TypeKind::Parameterized { parameters, .. } = &ty.kind else {
                return Err(format!("expected parameters for {name}"));
            };
            args.push(Expr::new(if mapper.holds_cells(ty) {
                "libjs_rust::api::MarkedVec::new(vm)"
            } else {
                "Vec::new()"
            }));
            for (index, parameter) in parameters.iter().enumerate() {
                let local = if name == "record" && index == 0 { "key" } else { "value" };
                args.push(converter(
                    mapper,
                    parameter,
                    identifier,
                    local,
                    mapper.brands(ty),
                    false,
                )?);
            }
            if name == "record" {
                "conversions::record_from_js"
            } else {
                "conversions::sequence_from_js"
            }
            .to_owned()
        }
        _ if matches!(
            name,
            "ArrayBuffer" | "SharedArrayBuffer" | "BufferSource" | "ArrayBufferView"
        ) || crate::syntax::TYPED_ARRAY_TYPES.contains(&name) =>
        {
            let allow_shared = has("AllowShared");
            let allow_resizable = has("AllowResizable");
            let method = match name {
                "ArrayBuffer" if allow_shared => {
                    return Err(format!("unsupported [AllowShared] ArrayBuffer for {identifier}"));
                }
                "ArrayBuffer" => "to_array_buffer",
                "SharedArrayBuffer" => "to_shared_array_buffer",
                "BufferSource" => "to_buffer_source",
                "ArrayBufferView" => "to_array_buffer_view",
                _ => {
                    args.push(Expr::new(format!("libjs_rust::api::TypedArrayKind::{name}")));
                    args.push(Expr::new(format!("{name:?}")));
                    "to_typed_array"
                }
            };
            let mut arguments = Arguments::new(args);
            arguments.push_struct(
                Expr::new("&conversions::BufferSourceRules"),
                [
                    (Ident::new("allow_shared"), Expr::new(allow_shared.to_string())),
                    (Ident::new("allow_resizable"), Expr::new(allow_resizable.to_string())),
                ],
            );
            return Ok(Conversion {
                function: Expr::new(format!("conversions::{method}")),
                arguments,
            });
        }
        _ => match native {
            RustType::Definition { path, borrows_vm } => {
                if name == "union" && (has("AllowShared") || has("AllowResizable")) {
                    return Err(format!(
                        "buffer annotations must be on the union members of {identifier}"
                    ));
                }
                if name == "union" && mapper.classify_union(ty)?.requires_identifier() {
                    args.push(Expr::new(format!("{identifier:?}")));
                    format!("{path}::from_js_with_identifier")
                } else if borrows_vm {
                    format!("{path}::from_js")
                } else {
                    format!("<{path} as conversions::FromJs>::from_js")
                }
            }
            RustType::Builtin(callback @ ("CallbackFunction" | "PromiseCallbackFunction" | "CallbackInterface")) => {
                format!("crate::bindings::callback::{callback}::from_js")
            }
            RustType::TypedCallback { interface, .. } => {
                let (callback, return_type) = if interface {
                    let (operation, return_type) = mapper.model.interfaces[name]
                        .members
                        .iter()
                        .find_map(|usage| {
                            if let MemberKind::Operation {
                                name: Some(name),
                                return_type,
                                ..
                            } = &usage.member.kind
                            {
                                Some((name, return_type))
                            } else {
                                None
                            }
                        })
                        .ok_or_else(|| format!("{name} has no named callback operation"))?;
                    args.push(Expr::new(format!("{operation:?}")));
                    ("TypedCallbackInterface", return_type)
                } else {
                    let DeclarationKind::Callback { return_type, .. } =
                        &mapper.model.definitions[name].declaration.kind
                    else {
                        return Err(format!("{name} is not a callback"));
                    };
                    ("TypedCallbackFunction", return_type)
                };
                args.push(converter(
                    mapper,
                    &mapper.model.resolve_type(return_type),
                    identifier,
                    "value",
                    false,
                    true,
                )?);
                format!("crate::bindings::callback::{callback}::from_js")
            }
            RustType::CppInterface if name == "WindowProxy" => "conversions::to_window_proxy".to_owned(),
            RustType::CppInterface if name == "union" => {
                let mut names = Vec::new();
                for member in mapper.union_members(ty) {
                    let TypeKind::Named(name) = member.kind else {
                        return Err(format!("unsupported interface union for {identifier}"));
                    };
                    names.push(format!(
                        "super::cpp_interface_names::{}",
                        module_name(&name).to_ascii_uppercase()
                    ));
                }
                args.push(Expr::new(format!("&[{}]", names.join(", "))));
                "conversions::to_cpp_interface_in_union".to_owned()
            }
            RustType::CppInterface => {
                args.push(Expr::new(format!(
                    "super::cpp_interface_names::{}",
                    module_name(name).to_ascii_uppercase()
                )));
                args.push(Expr::new(format!("{name:?}")));
                "conversions::to_cpp_interface".to_owned()
            }
            RustType::Exact(path) => format!("crate::bindings::interface::to_interface::<{path}>"),
            RustType::Polymorphic(path) => format!("<{path} as conversions::FromJs>::from_js"),
            _ => return Err(format!("unsupported conversion for {identifier} of type {name}")),
        },
    };
    Ok(Conversion {
        function: Expr::new(method),
        arguments: Arguments::new(args),
    })
}

pub(super) fn converter(
    mapper: &TypeMapper<'_, '_>,
    ty: &Type,
    identifier: &str,
    name: &str,
    stored: bool,
    callback: bool,
) -> Result<Expr, String> {
    if matches!(ty.kind, TypeKind::Parameterized { .. }) && mapper.holds_cells(ty) && !stored {
        return Err(format!("nested collection of cells in {identifier}"));
    }
    let Conversion { function, arguments } = conversion(
        mapper,
        ty,
        &ExtendedAttributes::default(),
        identifier,
        &Ident::new(name),
    )?;
    let mut expression = format!("{function}{}", arguments.inline());
    if stored && ty.is_named("any") {
        expression.push_str(".map(crate::bindings::world::StoredValue::from)");
    } else if stored && ty.is_named("object") {
        expression.push_str(
            ".map(|object| crate::bindings::world::StoredValue::from(libjs_rust::api::Value::from_object(object)))",
        );
    } else if stored && matches!(&ty.kind, TypeKind::Parameterized {name,..} if name == "Promise") {
        expression.push_str(".map(crate::bindings::world::StoredPromise::from)");
    }
    if ty.nullable {
        expression = format!("if {name}.is_nullish() {{ Ok(None) }} else {{ {expression}.map(Some) }}");
    }
    let vm = if !callback {
        ""
    } else if ty.is_named("boolean") {
        "_vm, "
    } else {
        "vm, "
    };
    Ok(Expr::new(format!("|{vm}{name}| {expression}")))
}

pub(crate) fn default_value(
    model: &Model<'_>,
    mapper: &TypeMapper<'_, '_>,
    ty: &Type,
    literal: &str,
) -> Result<Expr, String> {
    let ty = &model.resolve_type(ty);
    if ty.nullable {
        if literal == "null" {
            return Ok(Expr::new("None"));
        }
        let mut inner = ty.clone();
        inner.nullable = false;
        let value = default_value(model, mapper, &inner, literal)?;
        return Ok(Expr::new(format!("Some({value})")));
    }
    let native = mapper.rust_type(ty, UseSite::Argument)?;
    let string = literal.strip_prefix('"').and_then(|s| s.strip_suffix('"'));
    let invalid = || format!("unsupported default {literal} for {native}");
    let expression = match &ty.kind {
        TypeKind::Named(name) => match name.as_str() {
            "DOMString" | "USVString" | "ByteString" => {
                let text = string.filter(|s| s.is_ascii()).ok_or_else(invalid)?;
                match name.as_str() {
                    "USVString" => format!("conversions::UsvString::from_ascii(b{text:?})"),
                    "ByteString" => format!("conversions::ByteString::from_bytes(b{text:?}.to_vec())"),
                    _ => format!("ak::Utf16String::from_ascii(b{text:?})"),
                }
            }
            "boolean" if matches!(literal, "true" | "false") => literal.to_owned(),
            "any" if matches!(literal, "null" | "undefined") => {
                format!("libjs_rust::api::Value::{}", literal.to_ascii_uppercase())
            }
            "byte" | "octet" | "short" | "unsigned short" | "long" | "unsigned long" | "long long"
            | "unsigned long long" => {
                let value = crate::integer::integer_value(name, literal)?;
                format!("{value}_{native}")
            }
            "float" | "unrestricted float" | "double" | "unrestricted double" => {
                let value = literal.parse::<f64>().map_err(|_| invalid())?;
                if !value.is_finite() {
                    return Err(invalid());
                }
                format!("{value:?}_{native}")
            }
            _ => {
                let RustType::Definition { path, borrows_vm } = &native else {
                    return Err(invalid());
                };
                match &model.definitions[name.as_str()].declaration.kind {
                    DeclarationKind::Dictionary { .. } if literal == "{}" => {
                        let mut current = Some(name.as_str());
                        while let Some(name) = current {
                            let dictionary = &model.dictionaries[name];
                            if dictionary.members.iter().any(|(_, field)| field.required) {
                                return Err(format!("{name} has required members and cannot default to {{}}"));
                            }
                            current = dictionary.parent;
                        }
                        if *borrows_vm {
                            format!("{path}::empty(vm)")
                        } else {
                            format!("<{path} as conversions::EmptyDictionary>::empty()")
                        }
                    }
                    DeclarationKind::Enumeration(values) => {
                        let value = string
                            .filter(|value| values.iter().any(|variant| variant == value))
                            .ok_or_else(invalid)?;
                        format!("{path}::{}", enumeration_variant(value)?)
                    }
                    _ => return Err(invalid()),
                }
            }
        },
        TypeKind::Parameterized { name, .. } if name == "sequence" && literal == "[]" => {
            if native.borrows_vm() {
                "libjs_rust::api::MarkedVec::new(vm)".to_owned()
            } else {
                "Vec::new()".to_owned()
            }
        }
        TypeKind::Union(_) => {
            let RustType::Definition { path, .. } = &native else {
                return Err(invalid());
            };
            let mut candidates = Vec::new();
            for member in mapper.union_members(ty) {
                if let Ok(value) = default_value(model, mapper, &member, literal) {
                    let variant = mapper.union_variant(&member)?;
                    candidates.push(format!("{path}::{variant}({value})"));
                }
            }
            if candidates.len() != 1 {
                return Err(invalid());
            }
            candidates.pop().unwrap()
        }
        _ => return Err(invalid()),
    };
    Ok(Expr::new(expression))
}

fn required_value(local: &Ident, value: &Ident, ty: &Type, conversion: Conversion) -> Source {
    let Conversion { function, arguments } = conversion;
    if ty.nullable {
        return rust! {r#"
            let $local = if $value.is_nullish() {
                // 3. Otherwise, if V is null or undefined, then return the IDL nullable type T? value null.
                None
            } else {
                // 4. Otherwise, return the result of converting V using the rules for the inner IDL type T.
                Some($function$arguments?)
            };
        "#};
    }
    rust!("let $local = $function$arguments?;")
}

pub fn setter_value(
    model: &Model<'_>,
    mapper: &TypeMapper<'_, '_>,
    ty: &Type,
    attributes: &ExtendedAttributes,
    identifier: &str,
) -> Result<Source, String> {
    let ty = model.resolve_type(ty);
    if ty.is_named("any") {
        return Ok(rust!("let idl_value = v;"));
    }
    if let TypeKind::Named(name) = &ty.kind
        && let Some(definition) = model.definitions.get(name.as_str())
        && matches!(definition.declaration.kind, DeclarationKind::Enumeration(_))
    {
        if ty.nullable {
            return Err("nullable enumeration setter".into());
        }
        let path = super::Path::new(crate::names::definition_path(name, &definition.source.path));
        return Ok(rust! {r#"
            let s = v.to_utf16_string(vm)?;
            let Some(idl_value) = <$path as conversions::Enumeration>::from_string(&s) else {
                return Ok(Value::UNDEFINED);
            };
        "#});
    }
    property_setter_value(mapper, &ty, attributes, identifier)
}

pub(crate) fn property_setter_value(
    mapper: &TypeMapper<'_, '_>,
    ty: &Type,
    attributes: &ExtendedAttributes,
    identifier: &str,
) -> Result<Source, String> {
    let value = Ident::new("v");
    let conversion = conversion(mapper, ty, attributes, identifier, &value)?;
    Ok(required_value(&Ident::new("idl_value"), &value, ty, conversion))
}

pub fn branded_arguments(model: &Model<'_>, parameters: &[Argument]) -> Result<Source, String> {
    let mut bindings = Source::default();
    for parameter in parameters {
        let ty = model.resolve_type(&parameter.ty);
        let local = Ident::new(local_name(&parameter.name));
        let optional = parameter.optional && parameter.default_value.is_none();
        let layers = usize::from(optional) + usize::from(ty.nullable);
        let method = if ty.is_named("any") {
            "argument_unchecked"
        } else if ty.is_named("object") {
            "object_argument_unchecked"
        } else if matches!(&ty.kind, TypeKind::Parameterized {name,..} if name == "Promise") {
            if layers != 0 || parameter.variadic {
                return Err(format!("unsupported optional or variadic promise {}", parameter.name));
            }
            bindings.append(&rust!(
                "let $local = crate::bindings::world::StoredPromise::from($local);"
            ));
            continue;
        } else {
            continue;
        };
        if parameter.variadic && ty.is_named("any") {
            // NB: The argument list already holds StoredValues in a MarkedVec.
            continue;
        }
        if parameter.variadic {
            return Err(format!("variadic script value {}", parameter.name));
        }
        let method = Ident::new(method);
        let value = match layers {
            0 => rust!("let $local = unsafe { cx.$method($local) };"),
            1 => rust!("let $local = $local.map(|value| unsafe { cx.$method(value) });"),
            _ => rust! {r#"
                let $local = $local.map(|value| {
                    value.map(|value| unsafe { cx.$method(value) })
                });
            "#},
        };
        bindings.append(&rust! {r#"
            // SAFETY: The argument comes from the current native call.
            $value
        "#});
    }
    Ok(bindings)
}

pub fn argument(
    model: &Model<'_>,
    mapper: &TypeMapper<'_, '_>,
    argument: &Argument,
    index: usize,
) -> Result<Source, String> {
    for attribute in &argument.extended_attributes.0 {
        if !matches!(
            attribute.name.as_str(),
            "Clamp" | "EnforceRange" | "FlyString" | "LegacyNullToEmptyString" | "AllowShared" | "AllowResizable"
        ) {
            return Err(format!(
                "unsupported [{}] on argument {}",
                attribute.name, argument.name
            ));
        }
    }
    let ty = model.resolve_type(&argument.ty);
    let local = Ident::new(local_name(&argument.name));
    let value = Ident::new("v");
    let convert = conversion(mapper, &ty, &argument.extended_attributes, &argument.name, &value)?;
    if argument.variadic {
        let Conversion { function, arguments } = convert;
        if ty.nullable {
            return Err(format!("unsupported nullable variadic argument {}", argument.name));
        }
        let storage = if mapper.holds_cells(&ty) {
            rust!("let $local = libjs_rust::api::MarkedVec::new(vm);")
        } else {
            rust!("let mut $local = Vec::with_capacity(vm.argument_count().saturating_sub($index));")
        };
        let append = if ty.is_named("any") {
            rust!("$local.push(crate::bindings::world::StoredValue::from(v));")
        } else {
            rust!("$local.push($function$arguments?);")
        };
        return Ok(rust! {r#"
            $storage
            for i in $index..vm.argument_count() {
                // 1. Let V be args[i].
                let v = vm.argument(i);
                // 5. Otherwise, append to values the result of converting V to IDL type type.
                $append
            }
        "#});
    }

    let mut source = rust! {r#"
        // 1. Let V be args[i].
        let v = vm.argument($index);
    "#};
    if ty.is_named("any") {
        if argument.optional {
            let (missing, present) = match &argument.default_value {
                Some(literal) => (default_value(model, mapper, &ty, literal)?, Expr::new("v")),
                None => (Expr::new("None"), Expr::new("Some(v)")),
            };
            source.append(&rust! {r#"
                // 4. If optionality is “optional” and V is undefined, then:
                let $local = if v.is_undefined() {
                    $missing
                } else {
                    // 5. Otherwise, append to values the result of converting V to IDL type type.
                    $present
                };
            "#});
        } else {
            source.append(&rust!("let $local = v;"));
        }
        return Ok(source);
    }
    if !argument.optional {
        source.append(&required_value(&local, &value, &ty, convert));
        return Ok(source);
    }

    let Conversion { function, arguments } = convert;
    let (missing, present) = if let Some(literal) = &argument.default_value {
        let default = default_value(model, mapper, &ty, literal)?;
        let missing = rust! {r#"
            // 1. If the argument at index i is declared with a default value, then append to values that default value.
            $default
        "#};
        let present = if ty.nullable {
            rust!("if v.is_null() { None } else { Some($function$arguments?) }")
        } else {
            rust!("$function$arguments?")
        };
        (missing, present)
    } else {
        let missing = rust! {r#"
            // 2. Otherwise, append to values the special value “missing”.
            None
        "#};
        let present = if ty.nullable {
            rust!("Some(if v.is_null() { None } else { Some($function$arguments?) })")
        } else {
            rust!("Some($function$arguments?)")
        };
        (missing, present)
    };
    source.append(&rust! {r#"
        // 4. If optionality is “optional” and V is undefined, then:
        let $local = if v.is_undefined() {
            $missing
        } else {
            // 5. Otherwise, append to values the result of converting V to IDL type type.
            $present
        };
    "#});
    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    fn emit(declarations: &str, list: &str) -> Result<String, String> {
        let modules = [Module::parse(SourceFile {
            path: "Encoding/Codec.idl".to_owned(),
            text: format!("{declarations} interface Codec {{ undefined run({list}); }};"),
        })?];
        let model = Model::resolve(&modules)?;
        let mapper = TypeMapper::new(&model);
        let MemberKind::Operation { arguments, .. } = &model.interfaces["Codec"].members[0].member.kind else {
            panic!()
        };
        let mut source = Source::default();
        for (index, parameter) in arguments.iter().enumerate() {
            source.append(&argument(&model, &mapper, parameter, index)?);
        }
        Ok(source.into_string())
    }

    #[test]
    fn string_conversions_follow_typedefs() {
        let aliases = "typedef DOMString Text; typedef Text Label;";
        let parameters = r#"[LegacyNullToEmptyString] Label value, optional Label suffix = """#;
        assert_eq!(
            emit(aliases, parameters).unwrap(),
            emit("", &parameters.replace("Label", "DOMString")).unwrap(),
        );
        assert!(emit("", parameters).unwrap_err().contains("unknown type Label"));
        let changed = emit("typedef USVString Label;", "Label value").unwrap();
        assert!(changed.contains("conversions::to_usv_string("));
    }

    #[test]
    fn script_values_keep_optional_and_nullable_layers() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Handler.idl".to_owned(),
            text: "interface Handler { undefined run(any data, optional object? target); };".to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let MemberKind::Operation { arguments, .. } = &model.interfaces["Handler"].members[0].member.kind else {
            panic!()
        };
        let source = branded_arguments(&model, arguments).unwrap().into_string();
        assert!(source.contains("cx.argument_unchecked(idl_data)"));
        assert!(source.contains("idl_target.map(|value|"));
        assert!(source.contains("value.map(|value| unsafe { cx.object_argument_unchecked(value) })"));
    }

    #[test]
    fn text_encoder_arguments() {
        let encode = emit("", r#"optional USVString input = """#).unwrap();
        assert!(encode.contains("let idl_input = if v.is_undefined()"));
        assert!(encode.contains(r#"conversions::UsvString::from_ascii(b"")"#));
        assert!(encode.contains("conversions::to_usv_string(vm, v)?"));
        let into = emit("", "USVString source, [AllowShared] Uint8Array destination").unwrap();
        assert!(into.contains("let idl_source = conversions::to_usv_string(vm, v)?;"));
        assert!(into.contains("let idl_destination = conversions::to_typed_array("));
        assert!(into.contains("libjs_rust::api::TypedArrayKind::Uint8Array,"));
        assert!(into.contains("allow_shared: true,"));
        assert!(into.contains("allow_resizable: false,"));
        assert!(into.find("to_usv_string").unwrap() < into.find("vm.argument(1)").unwrap());
    }

    #[test]
    fn text_decoder_arguments() {
        let declarations = concat!(
            include_str!("../../../../Libraries/LibWeb/WebIDL/Buffers.idl"),
            "dictionary Options { boolean stream = false; };",
        );
        let construct = emit(
            declarations,
            r#"optional DOMString label = "utf-8", optional Options options = {}"#,
        )
        .unwrap();
        assert!(construct.contains(r#"ak::Utf16String::from_ascii(b"utf-8")"#));
        assert!(construct.contains("<crate::encoding::codec::Options as conversions::EmptyDictionary>::empty()"));
        assert!(construct.contains("<crate::encoding::codec::Options as conversions::FromJs>::from_js(vm, v)?"));
        let decode = emit(
            declarations,
            "optional AllowSharedBufferSource input, optional Options options = {}",
        )
        .unwrap();
        assert!(
            decode.contains("Some(<crate::encoding::codec::AllowSharedBufferSource as conversions::FromJs>::from_js(")
        );
    }

    #[test]
    fn defaults_use_idl_types_and_preserve_missing_and_null() {
        let source = emit(
            r#"enum Kind { "a-b", "b" }; typedef unsigned long Size;"#,
            r#"optional Size size = 1, optional Kind kind = "a-b", optional long? x, optional DOMString? y = null"#,
        )
        .unwrap();
        assert!(source.contains("1_u32"));
        assert!(source.contains("crate::encoding::codec::Kind::AB"));
        assert!(source.contains("Some(if v.is_null() { None } else { Some(conversions::to_long(vm, v)?) })"));
        assert!(source.contains("if v.is_null() { None } else { Some(conversions::to_dom_string(vm, v)?) }"));
    }

    #[test]
    fn conversion_attributes_and_variadics() {
        let source = emit(
            "",
            "[EnforceRange] unsigned long x, [Clamp] unsigned short y, double... values",
        )
        .unwrap();
        assert!(source.contains("conversions::to_unsigned_long_enforcing_range(vm, v)?"));
        assert!(source.contains("conversions::to_unsigned_short_clamping(vm, v)?"));
        assert!(source.contains("for i in 2..vm.argument_count()"));
        assert!(source.contains(r#"idl_values.push(conversions::to_double(vm, v, "values")?);"#));
    }

    #[test]
    fn variadic_arguments_keep_script_values_alive_during_conversion() {
        let source = emit("", "DOMString name, any... arguments").unwrap();
        assert!(source.contains("let idl_arguments = libjs_rust::api::MarkedVec::new(vm);"));
        assert!(source.contains("for i in 1..vm.argument_count()"));
        assert!(source.contains("idl_arguments.push(crate::bindings::world::StoredValue::from(v));"));
    }

    #[test]
    fn setters_use_the_supplied_value() {
        let modules = [Module::parse(SourceFile {
            path: "Encoding/Codec.idl".to_owned(),
            text: "interface Codec { [LegacyNullToEmptyString] attribute DOMString label; };".to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let member = model.interfaces["Codec"].members[0].member;
        let MemberKind::Attribute { ty, name, .. } = &member.kind else {
            panic!()
        };
        let setter = setter_value(&model, &TypeMapper::new(&model), ty, &member.extended_attributes, name).unwrap();
        assert_eq!(
            setter.as_str(),
            "let idl_value = conversions::to_dom_string_treating_null_as_empty(vm, v)?;\n"
        );
    }

    #[test]
    fn sequence_and_record_values_are_converted_in_order() {
        let source = emit(
            "",
            "sequence<long> values, record<DOMString, boolean> options, sequence<object> objects",
        )
        .unwrap();
        assert!(source.contains("|value| conversions::to_long(vm, value)"));
        assert!(source.contains("|key| conversions::to_dom_string(vm, key)"));
        assert!(source.contains("|value| conversions::to_boolean(value)"));
        assert!(source.contains("libjs_rust::api::MarkedVec::new(vm)"));
        assert!(source.contains("StoredValue::from(libjs_rust::api::Value::from_object(object))"));
    }

    #[test]
    fn callbacks_convert_the_result_in_the_callback_vm() {
        let source = emit(
            "callback Formatter = DOMString(); callback interface Filter { boolean test(); };",
            "Formatter formatter, Filter filter",
        )
        .unwrap();
        assert!(source.contains("TypedCallbackFunction::from_js("));
        assert!(source.contains("|vm, value| conversions::to_dom_string(vm, value)"));
        assert!(source.contains("TypedCallbackInterface::from_js("));
        assert!(source.contains(r#""test""#));
        assert!(source.contains("|_vm, value| conversions::to_boolean(value)"));
    }

    #[test]
    fn rejects_invalid_annotations_and_defaults() {
        assert!(emit("", "[Clamp] boolean flag").is_err());
        assert!(emit("", "[Clamp, EnforceRange] unsigned long size").is_err());
        assert!(emit("", "optional long size = true").is_err());
        assert!(
            emit(
                "dictionary D { required long x; }; dictionary E : D {};",
                "optional E options = {}"
            )
            .is_err()
        );
    }
}
