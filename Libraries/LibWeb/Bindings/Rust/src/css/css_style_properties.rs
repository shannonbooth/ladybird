/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSStyleProperties, https://drafts.csswg.org/cssom/#cssstyleproperties

use core::ffi::c_void;
use std::rc::Rc;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{
    AccessorPart, Attribute, FunctionObject, Gc, NativeAccessorFunctions, NativeFunction, Object, PropertyAttributes,
    PropertyKey, Realm, ThrowCompletionOr, Trace, Value, Vm,
};
use libweb_rust::computed_style_read::ComputedStyleDeclarations;
use libweb_rust::{NativeDeclarationBlock, css_property_names};

use super::css_rule::AnyCSSRule;
use super::css_style_declaration::{
    CSSPropertyID, CSSStyleDeclaration, DeclarationsOwner, DeclaredDeclarations, impl_declaration_wrappable,
};
use crate::bindings::conversions::{ToJs, to_dom_string_treating_null_as_empty};
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::interface::{
    Interface, InterfaceCell, Ref, SecurityCheckType, allocate, cell_into_abi, implementation_of, inherits, this_object,
};
use crate::bindings::world::{BrandedCallContext, with_call_context};
use crate::bindings::{WebIdlResult, with_custom_element_reactions};
use crate::html::environments::agent_data;

/// The name of each accessor of the CSS properties with the index of its property in the property names, in the order
/// the accessors are defined in.
// NB: Every realm of the agent defines the same accessors, so the agent makes their names once.
fn property_accessor_names(vm: &Vm) -> Rc<[(Utf16FlyString, u32)]> {
    agent_data(vm)
        .css_property_accessor_names
        .get_or_init(|| {
            let mut names = Vec::new();
            for (property_index, (property, _)) in css_property_names().enumerate() {
                let property_index = u32::try_from(property_index).expect("the CSS property count fits in u32");
                // https://drafts.csswg.org/cssom/#dom-cssstyleproperties-camel_cased_attribute
                let camel_cased = css_property_to_idl_attribute(property, false);
                names.push((Utf16FlyString::from_utf8(&camel_cased), property_index));
                // https://drafts.csswg.org/cssom/#dom-cssstyleproperties-webkit_cased_attribute
                if property.starts_with("-webkit-") {
                    let webkit_cased = css_property_to_idl_attribute(property, true);
                    names.push((Utf16FlyString::from_utf8(&webkit_cased), property_index));
                }
                // https://drafts.csswg.org/cssom/#dom-cssstyleproperties-dashed_attribute
                if property.contains('-') {
                    names.push((Utf16FlyString::from_utf8(property), property_index));
                }
            }
            names.into()
        })
        .clone()
}

/// Makes the getter or the setter of the accessor `key` of the CSS property at `property_index` of the property names.
fn make_property_function(
    vm: &Vm,
    realm: Gc<Realm>,
    key: &PropertyKey,
    property_index: u32,
    part: AccessorPart,
) -> Gc<FunctionObject> {
    let (property_name, property_id) = css_property_names()
        .nth(property_index as usize)
        .expect("the accessor is that of a CSS property");
    let accessor = CSSPropertyAccessor {
        property_name,
        property: CSSPropertyID(property_id),
    };
    if part == AccessorPart::Getter {
        NativeFunction::create(vm, accessor, property_getter, 0, key, Some(realm), Some("get"), None).upcast()
    } else {
        NativeFunction::create(vm, accessor, property_setter, 1, key, Some(realm), Some("set"), None).upcast()
    }
}

/// What an accessor of a CSS property captures. NB: The name is static, so the collector has nothing to see in it.
#[derive(Trace)]
struct CSSPropertyAccessor {
    #[gc(untraced)]
    property_name: &'static str,
    /// The property, which LibWeb is asked for by its ID, so that no call looks its name up.
    #[gc(untraced)]
    property: CSSPropertyID,
}

impl CSSPropertyAccessor {
    fn receiver(&self, vm: &Vm, kind: SecurityCheckType) -> ThrowCompletionOr<(Ref<CSSStyleProperties>, Gc<Realm>)> {
        let (wrapper, realm) = this_object(
            vm,
            CSSStyleProperties::wrapper_class(),
            CSSStyleProperties::NAME,
            self.property_name,
            kind,
        )?;
        Ok((implementation_of(wrapper), realm))
    }
}

fn property_getter(vm: &Vm, accessor: &CSSPropertyAccessor) -> ThrowCompletionOr<Value> {
    let (implementation, realm) = accessor.receiver(vm, SecurityCheckType::Getter)?;
    with_call_context(vm, realm, |cx| {
        implementation.declaration.get_by_id(accessor.property).to_js(cx)
    })
}

fn property_setter(vm: &Vm, accessor: &CSSPropertyAccessor) -> ThrowCompletionOr<Value> {
    let value = vm.argument(0);
    let (implementation, _) = accessor.receiver(vm, SecurityCheckType::Setter)?;
    let value = to_dom_string_treating_null_as_empty(vm, value)?;
    with_custom_element_reactions(|| implementation.declaration.set_by_id(accessor.property, value))
        .map_err(|exception| exception.throw_in_current_realm(vm))?;
    Ok(Value::UNDEFINED)
}

#[derive(Trace)]
#[repr(C)]
pub(crate) struct CSSStyleProperties {
    pub(crate) declaration: CSSStyleDeclaration,
}

impl_declaration_wrappable!(CSSStyleProperties);

inherits!(CSSStyleProperties, CSSStyleDeclaration, declaration);

/// https://drafts.csswg.org/cssom/#css-property-to-idl-attribute
fn css_property_to_idl_attribute(property: &str, lowercase_first: bool) -> String {
    // 1. Let output be the empty string.
    let mut output = String::new();

    // 2. Let uppercase next be unset.
    let mut uppercase_next = false;

    // 3. If the lowercase first flag is set, remove the first character from property.
    let property = if lowercase_first { &property[1..] } else { property };

    // 4. For each character c in property:
    for c in property.chars() {
        // 1. If c is "-", set uppercase next.
        if c == '-' {
            uppercase_next = true;
        }
        // 2. Otherwise, if uppercase next is set, unset uppercase next and append c converted to ASCII uppercase to
        //    output.
        else if uppercase_next {
            uppercase_next = false;
            output.push(c.to_ascii_uppercase());
        }
        // 3. Otherwise, append c to output.
        else {
            output.push(c);
        }
    }

    // 5. Return output.
    output
}

impl CSSStyleProperties {
    /// The object that getComputedStyle() returns.
    pub(crate) fn create_computed(
        vm: &Vm,
        element: CppCell,
        declarations: Option<ComputedStyleDeclarations>,
    ) -> Ref<Self> {
        allocate(vm, |_| Self {
            declaration: CSSStyleDeclaration::computed(element, declarations),
        })
    }

    /// The object of the declarations of the rule.
    pub(crate) fn create_for_rule(vm: &Vm, rule: AnyCSSRule) -> Ref<Self> {
        // https://drafts.csswg.org/cssom/#dom-cssstylerule-style
        // The style attribute must return a CSSStyleProperties object for the style rule, with the following properties:
        //     computed flag: Unset.
        //     readonly flag: Unset.
        //     declarations: The declared declarations in the rule, in specified order.
        //     parent CSS rule: The context object.
        //     owner node: Null.
        let block = rule.native_rule().cssom_declarations();
        allocate(vm, |_| Self {
            declaration: CSSStyleDeclaration::Declared(DeclaredDeclarations::new(DeclarationsOwner::Rule(rule), block)),
        })
    }

    fn declared(&self) -> &DeclaredDeclarations {
        self.declaration.declared().expect("C++ holds no computed style")
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyleproperties-cssfloat
    pub(crate) fn css_float(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The cssFloat attribute, on getting, must return the result of invoking getPropertyValue() with float as
        // argument.
        Ok(self.declaration.get("float"))
    }

    pub(crate) fn set_css_float(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        // On setting, the attribute must invoke setProperty() with float as first argument, as second argument the
        // given value, and no third argument. Any exceptions thrown must be re-thrown.
        self.declaration.set("float", value)
    }

    pub(crate) fn initialize(cx: &BrandedCallContext<'_>, prototype: Gc<Object>) {
        let vm = cx.vm();
        let realm = cx.realm();
        let attributes = PropertyAttributes::new(Attribute::CONFIGURABLE | Attribute::ENUMERABLE);
        for (name, property_index) in property_accessor_names(vm).iter() {
            let key = PropertyKey::from(name.clone());
            let functions = NativeAccessorFunctions::Made {
                maker: make_property_function,
                payload: *property_index,
            };
            prototype.define_native_accessor_with_functions(vm, realm, &key, functions, attributes);
        }
    }
}

/// The CSSStyleProperties of the inline style of the element, which takes over the block.
///
/// # Safety
///
/// `block` must be a block that the caller owns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_css_style_properties_create(
    element: &LentCppCell<cpp_class::Element>,
    block: *mut NativeDeclarationBlock,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let block = unsafe { *Box::from_raw(block) };
    // https://drafts.csswg.org/cssom/#dom-elementcssinlinestyle-style
    // The style attribute must return a CSS declaration block object whose readonly flag is unset, whose parent CSS
    // rule is null, and whose owner node is the context object.
    let owner = DeclarationsOwner::Element(CppCell::from_lent(element));
    cell_into_abi(allocate(element.vm(), |_| CSSStyleProperties {
        declaration: CSSStyleDeclaration::Declared(DeclaredDeclarations::new(owner, block)),
    }))
}

/// The declarations, which live as long as the object.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_properties_declarations(properties: &InterfaceCell) -> *const NativeDeclarationBlock {
    properties.object::<CSSStyleProperties>().declared().block()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_properties_is_updating(properties: &InterfaceCell) -> bool {
    properties.object::<CSSStyleProperties>().declared().is_updating()
}

/// Sets the property to the text, or removes it if the text is empty.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_properties_set_property(properties: &InterfaceCell, property_id: u16, value: usize) {
    // SAFETY: LibWeb hands over the string.
    let value = unsafe { Utf16String::from_raw_owned(value) };
    let properties = properties.object::<CSSStyleProperties>();
    let declared = properties.declared();
    declared.set_supported_property(property_id, &Utf16String::default(), &value, &Utf16String::default());
}

/// Sets the properties that the block declares.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_properties_set_properties(properties: &InterfaceCell, block: &NativeDeclarationBlock) {
    let properties = properties.object::<CSSStyleProperties>();
    let declared = properties.declared();
    declared.change_declarations(|declarations| declarations.cssom_set_all(block));
}

/// Takes the declarations of the block as they are, without updating the style attribute.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_properties_set_declarations(
    properties: &InterfaceCell,
    block: &NativeDeclarationBlock,
) {
    let properties = properties.object::<CSSStyleProperties>();
    properties.declared().block().cssom_replace(block);
}

/// Takes the declarations that the text parses as, without updating the style attribute.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_properties_set_declarations_from_text(properties: &InterfaceCell, text: usize) {
    // SAFETY: LibWeb hands over the string.
    let text = unsafe { Utf16String::from_raw_owned(text) };
    let properties = properties.object::<CSSStyleProperties>();
    properties.declared().set_declarations_from_text(&text);
}
