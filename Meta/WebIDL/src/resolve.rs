/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod references;
mod rust;

pub use rust::RustBinding;

use indexmap::{IndexMap, IndexSet};

use crate::input::SourceFile;
use crate::parser;
use crate::syntax::{
    ArgumentKind, AttributeModifier, Declaration, DeclarationKind, DictionaryMember, ExtendedAttributes, InterfaceKind,
    Member, MemberKind, SpecialOperation, Type, TypeKind, TypeName,
};

#[derive(Debug)]
pub struct Module {
    pub source: SourceFile,
    pub declarations: Vec<Declaration>,
}

impl Module {
    #[cfg(test)]
    pub(crate) fn fixture(path: impl Into<String>, text: impl Into<String>) -> Result<Self, String> {
        Self::parse(SourceFile {
            path: path.into(),
            text: text.into(),
        })
    }

    pub fn parse(source: SourceFile) -> Result<Self, String> {
        let declarations = parser::parse(&source.text)
            .map_err(|error| format!("{}: {}", source.location(error.offset), error.message))?;
        Ok(Self { source, declarations })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Definition<'a> {
    pub source: &'a SourceFile,
    pub declaration: &'a Declaration,
}

impl Definition<'_> {
    pub(crate) fn location(&self) -> String {
        self.source.location(self.declaration.span.start)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum PropertyKey {
    Named,
    Indexed,
}

#[derive(Debug)]
pub struct MemberUse<'a> {
    pub origin: Definition<'a>,
    pub member: &'a Member,
    pub(crate) special_operation: Option<(PropertyKey, SpecialOperation)>,
    pub exposure: Option<IndexSet<u16>>,
    pub extended_attributes: ExtendedAttributes,
}

impl MemberUse<'_> {
    pub(crate) fn location(&self) -> String {
        self.origin.source.location(self.member.span.start)
    }

    pub(crate) fn text(&self) -> &str {
        let span = self.member.span;
        &self.origin.source.text[span.start..span.end]
    }

    pub(crate) fn diagnostic(&self, interface: &str, error: String) -> String {
        format!("{}: {interface}: {error} in {}", self.location(), self.text())
    }

    pub(crate) fn has_identifier(&self) -> bool {
        matches!(self.member.kind, MemberKind::Operation { name: Some(_), .. })
    }

    fn is_getter(&self, key: PropertyKey) -> bool {
        self.special_operation == Some((key, SpecialOperation::Getter))
    }
}

#[derive(Debug)]
pub struct Interface<'a> {
    pub name: &'a str,
    pub kind: InterfaceKind,
    pub definition: Definition<'a>,
    pub parent: Option<&'a str>,
    pub extended_attributes: ExtendedAttributes,
    pub members: Vec<MemberUse<'a>>,
    special_operations: IndexMap<(PropertyKey, SpecialOperation), usize>,
    pub(crate) exposure: Option<IndexSet<u16>>,
    pub id: Option<u16>,
    binding: std::cell::OnceCell<Result<RustBinding, String>>,
}

impl Interface<'_> {
    // https://webidl.spec.whatwg.org/#qualified-name
    pub fn qualified_name(&self) -> String {
        // 1. Let identifier be the identifier of interface.
        let identifier = self.name;

        // 2. If interface has a [LegacyNamespace] extended attribute, then:
        //     1. Let namespace be the identifier argument of the [LegacyNamespace] extended attribute.
        if let Some(namespace) = self.extended_attributes.get("LegacyNamespace") {
            //     2. Return the concatenation of « namespace, identifier » with separator U+002E (.).
            return format!("{namespace}.{identifier}");
        }

        // 3. Return identifier.
        identifier.to_owned()
    }

    fn collect_special_operations(&mut self) -> Result<(), String> {
        for (index, usage) in self.members.iter().enumerate() {
            let Some((key, operation)) = usage.special_operation else {
                continue;
            };
            if let Some(first) = self.special_operations.insert((key, operation), index) {
                let description = format!("{key:?} property {operation:?}").to_ascii_lowercase();
                return Err(format!(
                    "{}: duplicate {description} on {}, first defined at {}",
                    usage.location(),
                    self.name,
                    self.members[first].location()
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn property_operation(&self, key: PropertyKey, operation: SpecialOperation) -> Option<&MemberUse<'_>> {
        self.special_operations
            .get(&(key, operation))
            .map(|&index| &self.members[index])
    }

    pub(crate) fn has_property_getter(&self, key: PropertyKey) -> bool {
        self.property_operation(key, SpecialOperation::Getter).is_some()
    }

    pub fn declares_unforgeable_members(&self) -> bool {
        self.members
            .iter()
            .any(|usage| usage.extended_attributes.contains("LegacyUnforgeable"))
    }

    pub fn implemented_in_rust(&self) -> bool {
        self.extended_attributes.get("ImplementedIn") == Some("Rust")
    }
}

#[derive(Debug)]
pub struct Dictionary<'a> {
    pub parent: Option<&'a str>,
    pub members: Vec<(Definition<'a>, &'a DictionaryMember)>,
}

#[derive(Debug)]
pub struct Model<'a> {
    pub definitions: IndexMap<&'a str, Definition<'a>>,
    pub interfaces: IndexMap<&'a str, Interface<'a>>,
    pub dictionaries: IndexMap<&'a str, Dictionary<'a>>,
    pub undeclared_globals: IndexMap<String, String>,
    pub(crate) wrapper_paths: Vec<Vec<&'a str>>,
    pub descendants: IndexMap<&'a str, Vec<&'a str>>,
    pub(crate) typedefs: IndexMap<&'a str, Type>,
}

pub(crate) fn identifiers(value: &str) -> impl Iterator<Item = &str> {
    value
        .strip_prefix('(')
        .and_then(|list| list.strip_suffix(')'))
        .unwrap_or(value)
        .split(',')
        .map(str::trim)
}

impl ExtendedAttributes {
    fn apply_defaults(&mut self, defaults: &Self) {
        for attribute in &defaults.0 {
            if !self.contains(&attribute.name) {
                self.0.push(attribute.clone());
            }
        }
    }
}

#[derive(Default)]
struct Declarations<'a> {
    definitions: IndexMap<&'a str, Definition<'a>>,
    partials: IndexMap<&'a str, Vec<Definition<'a>>>,
    includes: IndexMap<&'a str, IndexMap<&'a str, Definition<'a>>>,
}

impl<'a> Declarations<'a> {
    fn collect(modules: &'a [Module]) -> Result<Self, String> {
        let mut declarations = Self::default();
        for module in modules {
            for declaration in &module.declarations {
                let definition = Definition {
                    source: &module.source,
                    declaration,
                };
                let name = declaration.name.as_str();
                if let DeclarationKind::Includes { mixin } = &declaration.kind {
                    declarations
                        .includes
                        .entry(name)
                        .or_default()
                        .entry(mixin)
                        .or_insert(definition);
                } else if declaration.partial {
                    declarations.partials.entry(name).or_default().push(definition);
                } else if let Some(first) = declarations.definitions.insert(name, definition) {
                    return Err(format!(
                        "{}: duplicate definition of {name}, first defined at {}",
                        definition.location(),
                        first.location()
                    ));
                }
            }
        }
        Ok(declarations)
    }

    fn check_partials_and_includes(&self) -> Result<(), String> {
        for (name, parts) in &self.partials {
            for part in parts {
                let Some(base) = self.definitions.get(name) else {
                    return Err(format!("{}: partial definition of unknown {name}", part.location()));
                };
                match (&base.declaration.kind, &part.declaration.kind) {
                    (DeclarationKind::Interface { kind: a, .. }, DeclarationKind::Interface { kind: b, .. })
                        if a == b => {}
                    (DeclarationKind::Dictionary { .. }, DeclarationKind::Dictionary { .. }) => {}
                    _ => {
                        return Err(format!(
                            "{}: partial {name} has a different kind from {}",
                            part.location(),
                            base.location()
                        ));
                    }
                }
            }
        }
        for (&name, mixins) in &self.includes {
            for (&mixin, include) in mixins {
                for (target, expected) in [(name, InterfaceKind::Interface), (mixin, InterfaceKind::Mixin)] {
                    let Some(definition) = self.definitions.get(target) else {
                        return Err(format!(
                            "{}: unknown {expected:?} {target} in includes statement",
                            include.location()
                        ));
                    };
                    if !matches!(definition.declaration.kind, DeclarationKind::Interface {kind, ..} if kind == expected)
                    {
                        return Err(format!(
                            "{}: expected {target} to be a {expected:?}, defined at {}",
                            include.location(),
                            definition.location()
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn build_interfaces_and_dictionaries(self) -> Result<Model<'a>, String> {
        let mut model = Model {
            definitions: self.definitions,
            interfaces: IndexMap::new(),
            dictionaries: IndexMap::new(),
            descendants: IndexMap::new(),
            wrapper_paths: Vec::new(),
            undeclared_globals: IndexMap::new(),
            typedefs: IndexMap::new(),
        };
        model.resolve_typedefs()?;
        let parts = |name| {
            self.partials
                .get(name)
                .into_iter()
                .flatten()
                .copied()
                .filter(|part| part.declaration.extended_attributes.get("Exposed") != Some("Nobody"))
        };
        let mut id = 0u16;
        for (&name, &definition) in &model.definitions {
            let declaration = definition.declaration;
            match &declaration.kind {
                DeclarationKind::Interface { kind, parent, .. } => {
                    let mut interface = Interface {
                        name,
                        kind: *kind,
                        definition,
                        parent: parent.as_deref(),
                        extended_attributes: declaration.extended_attributes.clone(),
                        members: model.members(definition)?,
                        special_operations: IndexMap::new(),
                        exposure: None,
                        id: None,
                        binding: std::cell::OnceCell::new(),
                    };
                    for part in parts(name) {
                        interface.add_members(&model, part, None)?;
                    }
                    if let Some(mixins) = self.includes.get(name) {
                        for &mixin in mixins.keys() {
                            let mixin_definition = model.definitions[mixin];
                            interface.add_members(&model, mixin_definition, None)?;
                            for part in parts(mixin) {
                                interface.add_members(
                                    &model,
                                    part,
                                    Some(&mixin_definition.declaration.extended_attributes),
                                )?;
                            }
                        }
                    }
                    interface.check_member_names()?;
                    if *kind == InterfaceKind::Mixin {
                        continue;
                    }
                    if !crate::names::is_ident(name) {
                        return Err(format!(
                            "{}: invalid Rust interface name {name:?}",
                            definition.location()
                        ));
                    }
                    if *kind != InterfaceKind::CallbackInterface
                        || interface
                            .members
                            .iter()
                            .any(|usage| matches!(usage.member.kind, MemberKind::Constant { .. }))
                    {
                        id = id.checked_add(1).ok_or("too many intrinsic definitions")?;
                        interface.id = Some(id);
                    }
                    model.interfaces.insert(name, interface);
                }
                DeclarationKind::Dictionary { parent, .. } => {
                    let mut members = Vec::new();
                    for origin in std::iter::once(definition).chain(parts(name)) {
                        let DeclarationKind::Dictionary { members: fields, .. } = &origin.declaration.kind else {
                            unreachable!()
                        };
                        members.extend(fields.iter().map(|field| (origin, field)));
                    }
                    members.sort_by_key(|(_, field)| &field.name);
                    for [(first, a), (second, b)] in members.array_windows() {
                        if a.name == b.name {
                            return Err(format!(
                                "{}: duplicate member {name}.{}, first defined at {}",
                                second.source.location(b.span.start),
                                b.name,
                                first.source.location(a.span.start)
                            ));
                        }
                    }
                    model.dictionaries.insert(
                        name,
                        Dictionary {
                            parent: parent.as_deref(),
                            members,
                        },
                    );
                }
                _ => (),
            }
        }
        Ok(model)
    }
}

impl<'a> Model<'a> {
    pub fn resolve(modules: &'a [Module]) -> Result<Self, String> {
        let declarations = Declarations::collect(modules)?;
        declarations.check_partials_and_includes()?;
        let mut model = declarations.build_interfaces_and_dictionaries()?;
        model.check_inheritance()?;
        let mut descendants = IndexMap::<_, Vec<_>>::new();
        let mut wrapper_paths = Vec::new();
        for interface in model.interfaces.values() {
            model.check_collection_names(interface)?;
            let chain = model.inheritance_stack(interface);
            if interface.kind == InterfaceKind::Interface && interface.implemented_in_rust() {
                wrapper_paths.push(chain.iter().rev().map(|base| base.name).collect());
            }
            for ancestor in chain.into_iter().skip(1) {
                descendants.entry(ancestor.name).or_default().push(interface.name);
            }
        }
        model.descendants = descendants;
        // Class IDs and receiver projections both index this order, including Python-generated Rust wrappers.
        wrapper_paths.sort_unstable();
        model.wrapper_paths = wrapper_paths;
        model.check_references(modules)?;
        model.check_global_interfaces()?;
        model.resolve_exposures()?;
        for interface in model.interfaces.values_mut() {
            interface.collect_special_operations()?;
        }
        Ok(model)
    }

    // https://webidl.spec.whatwg.org/#Global
    fn check_global_interfaces(&self) -> Result<(), String> {
        for interface in self.interfaces.values() {
            if !interface.extended_attributes.contains("Global") {
                continue;
            }
            let name = interface.name;
            if let Some(&child) = self.descendants.get(name).and_then(|children| children.first()) {
                return Err(format!(
                    "{}: {child} cannot inherit from [Global] interface {name}",
                    self.definitions[child].location()
                ));
            }
            for base in self.inheritance_stack(interface) {
                if base.extended_attributes.contains("LegacyOverrideBuiltIns") {
                    return Err(format!(
                        "{}: [Global] on {name} conflicts with [LegacyOverrideBuiltIns] on {}",
                        interface.definition.location(),
                        base.name
                    ));
                }
            }
            for usage in &interface.members {
                let member = match &usage.member.kind {
                    MemberKind::Constructor { .. } => "a constructor",
                    MemberKind::Operation {
                        special: Some(SpecialOperation::Setter),
                        ..
                    } => "a property setter",
                    _ if usage.is_getter(PropertyKey::Indexed) => "an indexed property getter",
                    _ => continue,
                };
                return Err(format!(
                    "{}: [Global] interface {name} cannot define {member}",
                    usage.location()
                ));
            }
        }
        Ok(())
    }

    fn resolve_exposures(&mut self) -> Result<(), String> {
        let mut globals = IndexMap::<String, IndexSet<u16>>::new();
        for interface in self.interfaces.values() {
            if let Some(names) = interface.extended_attributes.get("Global") {
                let id = interface
                    .id
                    .ok_or_else(|| format!("{}: global has no interface ID", interface.definition.location()))?;
                for name in identifiers(names).chain(["*"]) {
                    globals.entry(name.to_owned()).or_default().insert(id);
                }
            }
        }

        let mut own_exposure_set = |value: &str, source: &SourceFile, offset| {
            let mut set = IndexSet::new();
            for name in identifiers(value) {
                if let Some(matches) = globals.get(name) {
                    set.extend(matches.iter().copied());
                } else if !matches!(name, "*" | "Nobody") {
                    self.undeclared_globals
                        .entry(name.to_owned())
                        .or_insert_with(|| source.location(offset));
                }
            }
            set
        };
        for interface in self.interfaces.values_mut() {
            let owner = interface.extended_attributes.get("Exposed").map(|value| {
                own_exposure_set(
                    value,
                    interface.definition.source,
                    interface.definition.declaration.span.start,
                )
            });
            for usage in &mut interface.members {
                let Some(exposed) = usage.extended_attributes.get("Exposed") else {
                    continue;
                };
                let mut set = own_exposure_set(exposed, usage.origin.source, usage.member.span.start);
                if let Some(owner) = &owner {
                    set.retain(|global| owner.contains(global));
                    if set == *owner {
                        continue;
                    }
                }
                usage.exposure = Some(set);
            }
            if interface.implemented_in_rust() {
                interface
                    .members
                    .retain(|usage| usage.exposure.as_ref().is_none_or(|set| !set.is_empty()));
            }
            interface.exposure = owner;
        }
        Ok(())
    }

    fn check_collection_names(&self, interface: &Interface<'_>) -> Result<(), String> {
        for usage in &interface.members {
            let (reserved, overridable): (&[&str], &[&str]) = match usage.member.kind {
                MemberKind::Iterable { .. } => (&["entries", "forEach", "keys", "values"], &[]),
                MemberKind::AsyncIterable { .. } => (&["entries", "keys", "values"], &[]),
                MemberKind::Maplike { readonly, .. } => (
                    &["entries", "forEach", "get", "has", "keys", "size", "values"],
                    if readonly { &[] } else { &["clear", "delete", "set"] },
                ),
                MemberKind::Setlike { readonly, .. } => (
                    &["entries", "forEach", "has", "keys", "size", "values"],
                    if readonly { &[] } else { &["add", "clear", "delete"] },
                ),
                _ => continue,
            };
            for base in self.inheritance_stack(interface) {
                for other in &base.members {
                    let (name, operation) = match &other.member.kind {
                        MemberKind::Attribute { name, .. } | MemberKind::Constant { name, .. } => (name, false),
                        MemberKind::Operation {
                            name: Some(name),
                            is_static: false,
                            ..
                        } => (name, true),
                        _ => continue,
                    };
                    if reserved.contains(&name.as_str()) || (!operation && overridable.contains(&name.as_str())) {
                        return Err(format!(
                            "{}: {}.{name} conflicts with the collection declaration on {} at {}",
                            other.location(),
                            base.name,
                            interface.name,
                            usage.location()
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn check_inheritance(&self) -> Result<(), String> {
        for (&name, definition) in &self.definitions {
            let mut current = name;
            let mut seen = IndexSet::new();
            loop {
                let parent = if let Some(interface) = self.interfaces.get(current) {
                    interface.parent
                } else {
                    self.dictionaries.get(current).and_then(|dictionary| dictionary.parent)
                };
                let Some(parent) = parent else { break };
                let location = || self.definitions[current].location();
                let Some(base) = self.definitions.get(parent) else {
                    return Err(format!("{}: {current} inherits from unknown {parent}", location()));
                };
                match (self.interfaces.get(current), self.interfaces.get(parent)) {
                    (Some(child), Some(base)) if child.kind == base.kind => (),
                    (None, None) if self.dictionaries.contains_key(parent) => {
                        let inherited = &self.dictionaries[parent].members;
                        for (origin, field) in &self.dictionaries[name].members {
                            if let Ok(index) = inherited.binary_search_by(|(_, member)| member.name.cmp(&field.name)) {
                                let (ancestor, original) = inherited[index];
                                return Err(format!(
                                    "{}: duplicate member {name}.{}, inherited from {parent} at {}",
                                    origin.source.location(field.span.start),
                                    field.name,
                                    ancestor.source.location(original.span.start)
                                ));
                            }
                        }
                    }
                    _ => {
                        return Err(format!(
                            "{}: {current} cannot inherit from {parent} defined at {}",
                            location(),
                            base.location()
                        ));
                    }
                }
                if !seen.insert(current) {
                    return Err(format!(
                        "{}: inheritance cycle through {current} at {}",
                        definition.location(),
                        location()
                    ));
                }
                current = parent;
            }
        }
        Ok(())
    }

    // https://webidl.spec.whatwg.org/#create-an-inheritance-stack
    pub fn inheritance_stack<'m>(&'m self, mut i: &'m Interface<'a>) -> Vec<&'m Interface<'a>> {
        // 1. Let stack be a new stack.
        let mut stack = Vec::new();

        // 2. Push I onto stack.
        stack.push(i);

        // 3. While I inherits from an interface,
        while let Some(parent) = i.parent {
            //     1. Let I be that interface.
            i = &self.interfaces[parent];

            //     2. Push I onto stack.
            stack.push(i);
        }

        // 4. Return stack.
        stack
    }
}

impl<'a> Interface<'a> {
    // https://webidl.spec.whatwg.org/#idl-operations
    fn check_member_names(&self) -> Result<(), String> {
        let mut names = IndexMap::<&str, &MemberUse<'_>>::new();
        for usage in &self.members {
            let (MemberKind::Constant { name, .. }
            | MemberKind::Attribute { name, .. }
            | MemberKind::Operation { name: Some(name), .. }) = &usage.member.kind
            else {
                continue;
            };
            let reserved = match usage.member.kind {
                MemberKind::Constant { .. } => matches!(name.as_str(), "prototype" | "length" | "name"),
                MemberKind::Attribute {
                    modifier: AttributeModifier::Static,
                    ..
                }
                | MemberKind::Operation { is_static: true, .. } => name == "prototype",
                _ => false,
            };
            if reserved {
                return Err(format!(
                    "{}: reserved member name {}.{name}",
                    usage.location(),
                    self.name
                ));
            }
            let Some(first) = names.get(name.as_str()) else {
                names.insert(name, usage);
                continue;
            };
            if matches!(
                (&first.member.kind, &usage.member.kind),
                (MemberKind::Operation { .. }, MemberKind::Operation { .. })
            ) {
                continue;
            }
            return Err(format!(
                "{}: duplicate member {}.{name}, first defined at {}",
                usage.location(),
                self.name,
                first.location()
            ));
        }
        Ok(())
    }

    fn add_members(
        &mut self,
        model: &Model<'a>,
        origin: Definition<'a>,
        mixin_defaults: Option<&ExtendedAttributes>,
    ) -> Result<(), String> {
        let mut members = model.members(origin)?;
        let mut attributes = origin.declaration.extended_attributes.clone();
        if let Some(defaults) = mixin_defaults {
            attributes.apply_defaults(defaults);
        }
        for attribute in ["Global", "LegacyOverrideBuiltIns"] {
            let Some(index) = attributes.0.iter().position(|a| a.name == attribute) else {
                continue;
            };
            let has_named_getter = members.iter().any(|usage| usage.is_getter(PropertyKey::Named));
            if !has_named_getter {
                return Err(format!(
                    "{}: [{attribute}] requires a named getter on the same partial interface",
                    origin.location()
                ));
            }
            self.extended_attributes.0.push(attributes.0.remove(index));
        }
        for usage in &mut members {
            usage.extended_attributes.apply_defaults(&attributes);
        }
        self.members.extend(members);
        Ok(())
    }
}

impl<'a> Model<'a> {
    fn members(&self, origin: Definition<'a>) -> Result<Vec<MemberUse<'a>>, String> {
        let DeclarationKind::Interface { members, .. } = &origin.declaration.kind else {
            unreachable!()
        };
        let mut uses = Vec::with_capacity(members.len());
        for member in members {
            let special_operation = if let MemberKind::Operation {
                special: Some(operation),
                arguments,
                ..
            } = &member.kind
            {
                let Some(identifier) = arguments.first() else {
                    return Err(format!(
                        "{}: special operation must have an identifier argument",
                        origin.source.location(member.span.start)
                    ));
                };
                let key = self.resolve_type(&identifier.idl_type);
                let required = !key.nullable && identifier.kind == ArgumentKind::Required;
                match key.kind {
                    TypeKind::Named(TypeName::DomString) if required => Some((PropertyKey::Named, *operation)),
                    TypeKind::Named(TypeName::UnsignedLong) if required && *operation != SpecialOperation::Deleter => {
                        Some((PropertyKey::Indexed, *operation))
                    }
                    _ => {
                        return Err(format!(
                            "{}: invalid identifier type for special operation",
                            origin.source.location(identifier.idl_type.span.start)
                        ));
                    }
                }
            } else {
                None
            };
            uses.push(MemberUse {
                origin,
                member,
                special_operation,
                exposure: None,
                extended_attributes: member.extended_attributes.clone(),
            });
        }
        Ok(uses)
    }

    fn resolve_typedefs(&mut self) -> Result<(), String> {
        let mut visiting = IndexSet::new();
        for index in 0..self.definitions.len() {
            let declaration = self.definitions[index].declaration;
            if let DeclarationKind::Typedef(idl_type) = &declaration.kind {
                self.expand_alias(&declaration.name, idl_type, &mut visiting)?;
            }
        }
        Ok(())
    }

    fn expand_alias(
        &mut self,
        name: &'a str,
        idl_type: &'a Type,
        visiting: &mut IndexSet<&'a str>,
    ) -> Result<(), String> {
        if self.typedefs.contains_key(name) {
            return Ok(());
        }
        if !visiting.insert(name) {
            let from = visiting.last().unwrap();
            return Err(format!(
                "{}: recursive typedef {name} defined at {}",
                self.definitions[from].location(),
                self.definitions[name].location()
            ));
        }
        let mut pending = vec![idl_type];
        while let Some(inner) = pending.pop() {
            match &inner.kind {
                TypeKind::Named(alias) => {
                    if let Some(definition) = self.definitions.get(alias.as_str())
                        && let DeclarationKind::Typedef(target) = &definition.declaration.kind
                    {
                        self.expand_alias(alias.as_str(), target, visiting)?;
                    }
                }
                kind => pending.extend(kind.children()),
            }
        }
        visiting.pop();
        self.typedefs.insert(name, self.resolve_type(idl_type));
        Ok(())
    }

    pub(crate) fn dictionary_chain<'m>(
        &'m self,
        dictionary: &'m Dictionary<'a>,
    ) -> impl Iterator<Item = &'m Dictionary<'a>> {
        std::iter::successors(Some(dictionary), |current| {
            current.parent.map(|name| &self.dictionaries[name])
        })
    }

    pub(crate) fn required_member_owner(&self, name: &str) -> Option<&'a str> {
        std::iter::successors(self.dictionaries.get_key_value(name), |(_, dictionary)| {
            self.dictionaries.get_key_value(dictionary.parent?)
        })
        .find(|(_, dictionary)| dictionary.members.iter().any(|(_, field)| field.required))
        .map(|(&name, _)| name)
    }

    pub fn resolve_type(&self, idl_type: &Type) -> Type {
        let mut resolved = idl_type.clone();
        self.resolve_in_place(&mut resolved);
        resolved
    }

    fn resolve_in_place(&self, idl_type: &mut Type) {
        match &mut idl_type.kind {
            TypeKind::Named(name) => {
                if let Some(alias) = self.typedefs.get(name.as_str()) {
                    idl_type.nullable |= alias.nullable;
                    idl_type.extended_attributes.apply_defaults(&alias.extended_attributes);
                    idl_type.kind = alias.kind.clone();
                }
            }
            TypeKind::Union(types) => types.iter_mut().for_each(|idl_type| self.resolve_in_place(idl_type)),
            TypeKind::Record(pair) => pair.iter_mut().for_each(|idl_type| self.resolve_in_place(idl_type)),
            TypeKind::Sequence(idl_type)
            | TypeKind::AsyncSequence(idl_type)
            | TypeKind::FrozenArray(idl_type)
            | TypeKind::ObservableArray(idl_type)
            | TypeKind::Promise(idl_type) => self.resolve_in_place(idl_type),
        }
    }
}
