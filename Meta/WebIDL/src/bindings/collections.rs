/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::emit::collections;

impl<'a> Bindings<'_, 'a> {
    pub(super) fn collections(
        &self,
        receiver: &resolve::Interface<'a>,
        output: &mut Interface<'a>,
        imports: &mut Imports,
        functions: &mut IndexSet<String>,
    ) -> Result<(), String> {
        for usage in &receiver.members {
            let attributes = &usage.extended_attributes;
            match &usage.member.kind {
                MemberKind::Stringifier | MemberKind::Attribute { stringifier: true, .. } => {
                    let method = if let MemberKind::Attribute { name, .. } = &usage.member.kind {
                        method_name(attributes, name)?
                    } else {
                        check_attributes(attributes, &["Exposed", "LegacyUnforgeable"])?;
                        "to_string".to_owned()
                    };
                    if !functions.insert("to_string_function".to_owned()) {
                        return Err(format!("{} has a duplicate toString function", receiver.name));
                    }
                    imports.to_js = true;
                    output.collections.has_receiver = true;
                    let unforgeable = attributes.contains("LegacyUnforgeable");
                    let (native, registration) = collections::stringifier(&Ident::new(method), unforgeable);
                    append_native(output, &native);
                    let exposure = Exposure::new(&receiver.extended_attributes, attributes)?;
                    let registration = exposure.guard(receiver.name, "toString", registration);
                    if unforgeable {
                        output.collections.unforgeable.append(&registration);
                    } else {
                        output.collections.stringifier = registration;
                    }
                }
                MemberKind::Maplike { .. }
                | MemberKind::Setlike { .. }
                | MemberKind::Iterable { .. }
                | MemberKind::AsyncIterable { .. }
                | MemberKind::Operation { special: Some(_), .. } => return Err("unsupported collection member".into()),
                _ => {}
            }
        }
        Ok(())
    }
}

fn append_native(output: &mut Interface<'_>, source: &Source) {
    if !output.natives.is_empty() {
        output.natives.line(0);
    }
    output.natives.append(source);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::interface::interface;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    fn emit(members: &str) -> Result<String, String> {
        let modules = [Module::parse(SourceFile {
            path: "DOM/A.idl".to_owned(),
            text: format!("[Exposed=*, ImplementedIn=Rust] interface A {{ {members} }};"),
        })?];
        let model = Model::resolve(&modules)?;
        Ok(interface(&Bindings::new(&model).interface("A")?).into_string())
    }

    #[test]
    fn stringifiers_use_the_getter_or_stringification_behavior() {
        let module = emit("stringifier readonly attribute USVString href;").unwrap();
        assert_eq!(module.matches("Implementation::href(&implementation, cx)").count(), 2);
        assert!(module.contains(r#""toString", web_native!(to_string_function), 0"#));

        let module = emit("[Exposed=Window] stringifier;").unwrap();
        assert!(module.contains("Implementation::to_string(&implementation, cx)"));
        assert!(module.contains("interface::realm_is_window(realm)"));
        assert!(emit("stringifier; stringifier;").unwrap_err().contains("duplicate"));
    }
}
