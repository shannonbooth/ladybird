/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::defaults::member_default;
use crate::emit::argument::{Conversion, conversion};
use crate::emit::{Ident, Literal, Path, Source, rust};
use crate::names::{definition_path, local_name, rust_identifier};
use crate::syntax::{DictionaryMember, TypeKind};
use crate::types::TypeMapper;

fn member_conversion(mapper: &TypeMapper<'_, '_>, member: &DictionaryMember) -> Result<Source, String> {
    let ty = mapper.model.resolve_type(&member.ty);
    let value = Ident::new("js_member_value");
    let Conversion { function, arguments } =
        conversion(mapper, &ty, &member.extended_attributes, &member.name, &value)?;
    let conversion = if ty.is_named("any") {
        rust!("crate::bindings::world::StoredValue::from($value)")
    } else if ty.is_named("object") {
        rust!("crate::bindings::world::StoredValue::from(Value::from_object($function$arguments?))")
    } else if matches!(&ty.kind, TypeKind::Parameterized { name, .. } if name == "Promise") {
        rust!("crate::bindings::world::StoredPromise::from($function$arguments?)")
    } else {
        rust!("$function$arguments?")
    };
    if !ty.nullable {
        return Ok(conversion);
    }
    Ok(rust! {r#"
        // https://webidl.spec.whatwg.org/#js-to-nullable
        // 3. Otherwise, if V is null or undefined, then return the IDL nullable type T? value null.
        if js_member_value.is_nullish() {
            None
        } else {
            // 4. Otherwise, return the result of converting V using the rules for the inner IDL type T.
            Some(
                $conversion
            )
        }
    "#})
}

// https://webidl.spec.whatwg.org/#js-to-dictionary
pub fn dictionary_from_js(mapper: &TypeMapper<'_, '_>, name: &str) -> Result<Source, String> {
    let model = mapper.model;
    let dictionary = model
        .dictionaries
        .get(name)
        .ok_or_else(|| format!("unknown dictionary {name}"))?;
    let path = Path::new(definition_path(name, &model.definitions[name].source.path));
    let mut parent = Source::default();
    let mut fields = Source::default();
    if let Some(base) = dictionary.parent {
        let path = Path::new(definition_path(base, &model.definitions[base].source.path));
        parent = if mapper.dictionary_borrows_vm(base) {
            rust!("let parent = $path::from_js(vm, js_dict)?;")
        } else {
            rust!("let parent = <$path as conversions::FromJs>::from_js(vm, js_dict)?;")
        };
        fields.append(&rust!("parent,"));
    }
    let object = Ident::new(if dictionary.members.is_empty() {
        "_object"
    } else {
        "object"
    });
    let dictionary_name = Literal(name);
    let mut body = rust! {r#"
        // 1. If jsDict is not an Object and jsDict is neither undefined nor null, then throw a TypeError.
        let $object = conversions::dictionary_object(vm, js_dict, $dictionary_name)?;

        // 2. Let idlDict be an empty ordered map, representing a dictionary of type D.
        // NB: Each populated entry is a local until the struct is complete.
        // 3. Let dictionaries be a list consisting of D and all of D’s inherited dictionaries, in order from least to most derived.
        // 4. For each dictionary dictionary in dictionaries, in order:
        $parent
        //     1. For each dictionary member member declared on dictionary, in lexicographical order:
    "#};
    for (origin, member) in &dictionary.members {
        let diagnostic = |error: String| {
            let location = origin.source.location(member.span.start);
            format!("{location}: {name}.{}: {error}", member.name)
        };
        let key = Literal(&member.name);
        let field = Ident::new(rust_identifier(&member.name));
        let local = Ident::new(local_name(&member.name));
        let conversion = member_conversion(mapper, member).map_err(&diagnostic)?;
        let entry = if member.required || member.default_value.is_some() {
            rust!("idl_member_value")
        } else {
            rust!("Some(idl_member_value)")
        };
        body.append(&rust! {r#"
            //         1. Let key be the identifier of member.
            let key = const { &PropertyKey::from_constant_string($key) };
            //         2. If jsDict is either undefined or null, then:
            //             1. Let jsMemberValue be undefined.
            //         3. Otherwise,
            //             1. Let jsMemberValue be ? Get(jsDict, key).
        "#});
        let present = rust! {r#"
            //         4. If jsMemberValue is not undefined, then:
            Some(js_member_value) => {
                //             1. Let idlMemberValue be the result of converting jsMemberValue to an IDL value whose type is the type member is declared to be of.
                let idl_member_value = {
                    $conversion
                };
                //             2. Set idlDict[key] to idlMemberValue.
                $entry
            }
        "#};
        let absent = if member.default_value.is_some() {
            let default = member_default(model, mapper, member).map_err(diagnostic)?;
            rust! {r#"
                //         5. Otherwise, if jsMemberValue is undefined but member has a default value, then:
                None => {
                    //             1. Let idlMemberValue be member’s default value.
                    let idl_member_value = $default;
                    //             2. Set idlDict[key] to idlMemberValue.
                    idl_member_value
                }
            "#}
        } else if member.required {
            rust! {r#"
                //         6. Otherwise, if jsMemberValue is undefined and member is required, then throw a TypeError.
                None => {
                    return vm.throw_completion(
                        ErrorKind::TypeError,
                        ErrorType::MissingRequiredProperty,
                        &[&$key],
                    );
                }
            "#}
        } else {
            rust!("None => None,")
        };
        body.append(&rust! {r#"
            let $local = match conversions::dictionary_member(vm, object, key)? {
                $present
                $absent
            };
        "#});
        fields.append(&rust!("$field: $local,"));
    }
    body.newline();
    body.append(&rust! {r#"
        // 5. Return idlDict.
        Ok(Self {
            $fields
        })
    "#});
    if mapper.dictionary_borrows_vm(name) {
        Ok(rust! {r#"
            impl<'vm> $path<'vm> {
                // https://webidl.spec.whatwg.org/#js-to-dictionary
                pub(crate) fn from_js(vm: &'vm Vm, js_dict: Value) -> ThrowCompletionOr<Self> {
                    $body
                }
            }
        "#})
    } else {
        Ok(rust! {r#"
            impl conversions::FromJs for $path {
                // https://webidl.spec.whatwg.org/#js-to-dictionary
                fn from_js(vm: &Vm, js_dict: Value) -> ThrowCompletionOr<Self> {
                    $body
                }
            }
        "#})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};

    #[test]
    fn inherited_members_are_read_first_and_missing_values_are_distinct() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "
                dictionary Base { boolean z; };
                dictionary Options : Base { required long c; boolean b = false; boolean? a; };
            "
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let source = dictionary_from_js(&mapper, "Options").unwrap().into_string();
        let parent = source.find("let parent =").unwrap();
        let a = source.find("let idl_a =").unwrap();
        let b = source.find("let idl_b =").unwrap();
        let c = source.find("let idl_c =").unwrap();
        assert!(parent < a && a < b && b < c);
        assert!(source[a..b].contains("Some(idl_member_value)"));
        assert!(source[a..b].contains("None => None,"));
        assert!(source[b..c].contains("let idl_member_value = false;"));
        assert!(source[c..].contains("ErrorType::MissingRequiredProperty"));
    }
}
