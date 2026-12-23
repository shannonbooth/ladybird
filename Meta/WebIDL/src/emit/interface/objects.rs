/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use indexmap::IndexSet;

use super::collections::{PropertyKey, has_property_getter};
use super::layout::{self, Layout, PropertyLayout};
use super::properties::{Site, define_the_attributes, define_the_operations};
use crate::emit::overload::overload_resolution_algorithm;
use crate::emit::{Arguments, Expr, Ident, Literal, Path, Source, Type, rust};
use crate::inheritance::Inheritance;
use crate::names::{implementation_path, wrapper_host_class};
use crate::overloads::compute_the_effective_overload_set;
use crate::resolve;
use crate::syntax::{Argument, InterfaceKind};
use crate::types::TypeMapper;

pub struct Interface<'a> {
    pub module: Ident,
    pub idl: &'a resolve::Interface<'a>,
    pub functions: IndexSet<String>,
    pub inheritance: Inheritance,
    pub layout: Layout,
    pub collections: Collections,
    pub natives: Source,
    pub properties: Vec<Property<'a>>,
    pub constructors: Vec<Constructor<'a>>,
}

#[derive(Default)]
pub struct Collections {
    pub stringifier: Source,
    pub iterable: Source,
    pub async_iterable: Source,
    pub unforgeable: Source,
    pub has_receiver: bool,
}

pub struct Constructor<'a> {
    pub parameters: &'a [Argument],
    pub method: Path,
    pub arguments: Vec<Expr>,
    pub brands: Source,
}

pub enum Property<'a> {
    Constant {
        name: &'a str,
        value: i128,
    },
    Attribute {
        is_static: bool,
        layout: PropertyLayout,
        name: &'a str,
        getter: Ident,
        setter: Option<Ident>,
        observable_array: Option<Ident>,
    },
    UnimplementedAttribute {
        name: &'a str,
    },
    UnimplementedOperation {
        name: &'a str,
    },
    ReflectedAttribute {
        name: &'a str,
        layout: PropertyLayout,
        number: Path,
    },
    Operation {
        is_static: bool,
        returns_values_of_other_worlds: bool,
        layout: PropertyLayout,
        name: &'a str,
        function: Ident,
        length: usize,
    },
}

impl Interface<'_> {
    pub(super) fn property_layouts(&self) -> impl Iterator<Item = (&str, &PropertyLayout)> {
        self.properties.iter().filter_map(|property| match property {
            Property::Attribute { name, layout, .. }
            | Property::ReflectedAttribute { name, layout, .. }
            | Property::Operation { name, layout, .. } => Some((*name, layout)),
            _ => None,
        })
    }
}

pub(super) fn module(mapper: &TypeMapper<'_, '_>, interface: &Interface<'_>) -> Result<Source, String> {
    let module = &interface.module;
    let idl = interface.idl;
    let name = Literal(idl.name);
    let id = usize::from(idl.id.unwrap());
    let wrapper = Ident::new(wrapper_host_class(idl.name));
    let implementation = Path::new(implementation_path(idl.name, &idl.definition.source.path));
    let mut imports = rust! {r#"
        #[allow(unused_imports)]
        use libjs_rust::api::{ErrorKind, ErrorType, Gc, Object, Realm, ThrowCompletionOr, Value, Vm};
        #[allow(unused_imports)]
        use crate::bindings::{
            CallContext, WebIdlResultExt,
            conversions::{self, ToJs},
            world_boundary::web_native,
        };
    "#};
    if interface.properties.iter().any(|property| {
        matches!(
            property,
            Property::Attribute {
                observable_array: Some(_),
                ..
            }
        )
    }) {
        imports.append(&rust!("use crate::webidl::observable_array::ObservableArrayAttribute;"));
    }
    let natives = &interface.natives;

    let parent = match &interface.inheritance.parent_id {
        Some(id) => Expr::new(format!("Some({id})")),
        None => Expr::new("None"),
    };

    let unforgeable_members = match &interface.inheritance.unforgeable_members {
        Some(id) => rust!("const UNFORGEABLE_MEMBERS_INTERFACE: Option<u16> = Some($id);"),
        None => Source::default(),
    };

    let mut constants = Source::default();
    let mut count = 0;
    for property in &interface.properties {
        if let Property::Constant { name, value } = property {
            let name = Literal(name);
            let value = Expr::new(format!("{value}.0"));
            constants.append(&rust!("($name, $value),"));
            count += 1;
        }
    }
    let constants = if count > 0 {
        rust! {r#"
            static CONSTANTS: [(&str, f64); $count] = [
                $constants
            ];
        "#}
    } else {
        Source::default()
    };

    if idl.kind == InterfaceKind::Namespace {
        let initialize = create_a_namespace_object(interface, count);
        return Ok(rust! {r#"
            pub(crate) mod $module {
                $imports
                use crate::bindings::interface;
                use $implementation as Implementation;
                $constants

                $natives

                $initialize
            }
        "#});
    }

    let has_receiver = interface.collections.has_receiver
        || interface.properties.iter().any(|property| {
            matches!(
                property,
                Property::Attribute {
                    is_static: false,
                    observable_array: None,
                    ..
                } | Property::Operation { is_static: false, .. }
            )
        });

    let mut methods = Source::default();
    if let Some(event) = &interface.layout.event {
        methods.append(&layout::event_interface(event));
        methods.newline();
    }
    let direct_getters = layout::direct_getters(interface);
    let has_descendants = !interface.inheritance.descendants.is_empty();
    // NB: FileSystemWritableFileStream keeps its WritableStream in a separate cell.
    let inline_receiver =
        has_receiver && has_descendants && interface.layout.event.is_none() && idl.name != "WritableStream";
    if inline_receiver || (has_descendants && !direct_getters.is_empty()) {
        methods.append(&layout::subclass_layout(interface));
        methods.newline();
    }
    if !direct_getters.is_empty() {
        methods.append(&direct_getters);
        methods.newline();
    }
    if has_receiver && !has_descendants && !interface.layout.location {
        methods.append(&rust! {r#"
            use interface::LeafInterface;

            // SAFETY: No interface inherits from this interface.
            unsafe impl LeafInterface for Implementation {}
        "#});
        methods.newline();
    } else if has_receiver {
        let (receiver, ty, get) = if interface.inheritance.descendants.is_empty() {
            (
                Source::default(),
                Type::new("Ref<Implementation>"),
                Expr::new("interface::implementation_of(object)"),
            )
        } else if interface.layout.event.is_some() {
            (
                Source::default(),
                Type::new("Ref<Implementation>"),
                Expr::new("unsafe { crate::dom::event::event_of_wrapper(object) }"),
            )
        } else if inline_receiver {
            (
                rust! {r#"
                    const _: () = assert!(SUBCLASSES_SHARE_LAYOUT);
                    type Receiver = interface::Receiver<Implementation>;
                "#},
                Type::new("Receiver"),
                Expr::new("unsafe { Receiver::from_wrapper(object) }"),
            )
        } else {
            (
                indirect_receiver(interface),
                Type::new("Receiver"),
                Expr::new("receiver_of(object)"),
            )
        };
        if !receiver.is_empty() {
            methods.append(&receiver);
            methods.newline();
        }
        let check = if interface.layout.location {
            rust!("interface::perform_a_security_check(vm, Value::from_object(object), identifier, check_type)?;")
        } else if inline_receiver || (interface.layout.event.is_some() && has_descendants) {
            rust!("// SAFETY: this_object checked the interface and all descendants share its layout.")
        } else {
            Source::default()
        };
        methods.append(&rust! {r#"
            impl Implementation {
                fn this_implementation<'vm>(
                    vm: &'vm Vm,
                    identifier: &str,
                    check_type: SecurityCheckType,
                ) -> ThrowCompletionOr<($ty, CallContext<'vm>)> {
                    // AD-HOC: Bindings use the receiver’s realm unless [NeedsCallerRealm] requests the current realm.
                    let (object, realm) = this_object(
                        vm,
                        Implementation::wrapper_class(),
                        Implementation::NAME,
                        identifier,
                        check_type,
                    )?;
                    $check
                    Ok(($get, CallContext::new(vm, realm)))
                }
            }

        "#});
        methods.newline();
    }
    if !natives.is_empty() {
        methods.append(natives);
        methods.newline();
    }
    let unforgeable = &interface.collections.unforgeable;
    if interface.property_layouts().any(|(_, layout)| layout.unforgeable) || !unforgeable.is_empty() {
        let operations = define_the_operations(interface, Site::Unforgeable);
        let attributes = define_the_attributes(interface, Site::Unforgeable);
        methods.append(&rust! {r#"
            pub(crate) fn define_unforgeable_members(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {
                $operations
                $attributes
                $unforgeable
            }
        "#});
        methods.newline();
    }
    let global = idl.extended_attributes.contains("Global");
    let named_properties = global && has_property_getter(mapper.model, idl, PropertyKey::Named);
    if named_properties {
        methods.append(&create_a_named_properties_object(interface));
        methods.newline();
    }
    if global {
        methods.append(&internally_create_a_new_object_implementing_the_interface(interface));
        methods.newline();
    }
    let prototype = create_an_interface_prototype_object(interface, &parent, count, named_properties);
    let object = create_an_interface_object(mapper, interface, &parent, count)?;
    Ok(rust! {r#"
        pub(crate) mod $module {
            $imports
            use libjs_rust::api::{EmbedderClass, JSHostClass};
            #[allow(unused_imports)]
            use crate::bindings::interface::{self, Interface, Ref, SecurityCheckType, Wrapped, cell_class, this_object};
            use $implementation as Implementation;

            pub(crate) const INTERFACE_NAME: u16 = $id;
            static CELL_CLASS: EmbedderClass<Wrapped<Implementation>> = cell_class($name);
            $constants

            impl Interface for Implementation {
                const CELL_CLASS: &'static EmbedderClass<Wrapped<Self>> = &CELL_CLASS;
                const INTERFACE_NAME: u16 = INTERFACE_NAME;
                const NAME: &'static str = $name;
                $unforgeable_members

                fn wrapper_class() -> &'static JSHostClass {
                    &super::wrapper_classes::$wrapper
                }
            }

            $methods
            $prototype

            $object
        }
    "#})
}

fn indirect_receiver(interface: &Interface<'_>) -> Source {
    let name = Ident::new(interface.idl.name);
    let mut variants = rust!("$name(Ref<Implementation>),");
    let mut arms = rust!("Self::$name(object) => object,");
    let mut choices = rust! {r#"
        if let Some(object) = interface::implementation_if::<Implementation>(object) {
            return Receiver::$name(object);
        }
    "#};
    for descendant in &interface.inheritance.descendants {
        let name = &descendant.name;
        let path = &descendant.implementation;
        variants.append(&rust!("$name(Ref<$path>),"));
        let mut steps = rust!("let object: &$path = object;");
        for parent in &descendant.intermediate_parents {
            steps.append(&rust!("let object: &$parent = Inherits::parent(object);"));
        }
        arms.append(&rust! {r#"
            Self::$name(object) => {
                $steps
                Inherits::parent(object)
            }
        "#});
        choices.append(&rust! {r#"
            if let Some(object) = interface::implementation_if::<$path>(object) {
                return Receiver::$name(object);
            }
        "#});
    }

    rust! {r#"
        enum Receiver {
            $variants
        }

        impl core::ops::Deref for Receiver {
            type Target = Implementation;

            fn deref(&self) -> &Implementation {
                use crate::bindings::interface::Inherits;
                match self {
                    $arms
                }
            }
        }

        fn receiver_of(object: Gc<Object>) -> Receiver {
            $choices
            unreachable!("the wrapper holds an object of this interface or one that inherits from it")
        }
    "#}
}

// https://webidl.spec.whatwg.org/#create-a-named-properties-object
fn create_a_named_properties_object(interface: &Interface<'_>) -> Source {
    let class_string = Literal(&format!("{}Properties", interface.idl.name));
    let proto = if let Some(parent) = &interface.inheritance.parent_id {
        rust!("let proto = interface::interface_prototype_object(realm, $parent);")
    } else {
        rust!("let proto = realm.intrinsics().object_prototype(vm);")
    };
    rust! {r#"
        // https://webidl.spec.whatwg.org/#create-a-named-properties-object
        pub(crate) fn create_named_properties_object(vm: &Vm, realm: Gc<Realm>) -> Gc<Object> {
            use crate::bindings::platform_object::NamedPropertiesObjectClass;
            static CLASS: NamedPropertiesObjectClass = NamedPropertiesObjectClass::new($class_string);

            // 1. Let proto be null.
            // 2. If interface is declared to inherit from another interface, then set proto to the interface prototype
            //    object in realm for the inherited interface.
            // 3. Otherwise, set proto to realm.[[Intrinsics]].[[%Object.prototype%]].
            $proto

            // 4. Let obj be MakeBasicObject(« [[Prototype]], [[Extensible]] »).
            // 5. Set obj.[[GetOwnProperty]] as specified in § 3.7.4.1 [[GetOwnProperty]].
            // 6. Set obj.[[DefineOwnProperty]] as specified in § 3.7.4.2 [[DefineOwnProperty]].
            // 7. Set obj.[[Delete]] as specified in § 3.7.4.3 [[Delete]].
            // 8. Set obj.[[SetPrototypeOf]] as specified in § 3.7.4.4 [[SetPrototypeOf]].
            // 9. Set obj.[[PreventExtensions]] as specified in § 3.7.4.5 [[PreventExtensions]].
            // 10. Set obj.[[Prototype]] to proto.
            // 11. Return obj.
            CLASS.create(vm, realm, proto)
        }
    "#}
}

// https://webidl.spec.whatwg.org/#internally-create-a-new-object-implementing-the-interface
fn internally_create_a_new_object_implementing_the_interface(interface: &Interface<'_>) -> Source {
    let operations = define_the_operations(interface, Site::Global);
    let attributes = define_the_attributes(interface, Site::Global);
    let Collections {
        stringifier,
        iterable,
        async_iterable,
        ..
    } = &interface.collections;
    rust! {r#"
        // https://webidl.spec.whatwg.org/#internally-create-a-new-object-implementing-the-interface
        pub(crate) fn initialize_global_object(
            vm: &Vm,
            realm: Gc<Realm>,
            instance: Gc<Object>,
            exposed: &[crate::bindings::intrinsics::ExposedInterface],
        ) {
            // 1. Assert: interface is exposed in realm.
            // 2. If newTarget is undefined, then:
            //     1. Let prototype be the interface prototype object for interface in realm.
            let prototype = interface::interface_prototype_object(realm, INTERFACE_NAME);

            // 3. Otherwise:
            //     1. Assert: IsCallable(newTarget) is true.
            //     2. Let prototype be ? Get(newTarget, "prototype").
            //     3. If prototype is not an Object, then:
            //         1. Let targetRealm be ? GetFunctionRealm(newTarget).
            //         2. Set prototype to the interface prototype object for interface in targetRealm.
            // NB: Global interfaces have no constructor.

            // 4. Let slots be « [[Prototype]], [[Extensible]], [[Realm]], [[PrimaryInterface]] ».
            // 5. If interface is DOMException, append [[ErrorData]] to slots.
            // 6. Let instance be MakeBasicObject(slots).
            // 7. Set instance.[[Realm]] to realm.
            // 8. Set instance.[[PrimaryInterface]] to interface.
            // NB: The runtime passes the new global wrapper to this initializer.
            // 9. Set instance.[[Prototype]] to prototype.
            instance.set_prototype(vm, Some(prototype));

            // 10. Let interfaces be the inclusive inherited interfaces of interface.
            // 11. For every interface ancestor interface in interfaces:
            //     1. Let unforgeables be the value of the [[Unforgeables]] slot of the interface object of ancestor
            //        interface in realm.
            //     2. Let keys be ! unforgeables.[[OwnPropertyKeys]]().
            //     3. For each element key of keys:
            //         1. Let descriptor be ! unforgeables.[[GetOwnProperty]](key).
            //         2. Perform ! DefinePropertyOrThrow(instance, key, descriptor).
            // NB: The runtime installs unforgeable members when creating the wrapper.

            // 12. If interface is declared with the [Global] extended attribute, then:
            //     1. Define the regular operations of interface on instance, given realm.
            $operations
            $stringifier
            //     2. Define the regular attributes of interface on instance, given realm.
            $attributes
            //     3. Define the iteration methods of interface on instance given realm.
            $iterable
            //     4. Define the asynchronous iteration methods of interface on instance given realm.
            $async_iterable
            //     5. Define the global property references on instance, given realm.
            crate::bindings::intrinsics::define_exposed_interfaces(vm, realm, instance, exposed);
            //     6. Set instance.[[SetPrototypeOf]] as defined in § 3.8.1 [[SetPrototypeOf]].
            // NB: The global wrapper’s host class makes its prototype immutable.

            // 13. Otherwise, if interfaces contains an interface which supports indexed properties, named properties,
            //     or both:
            //     1. Set instance.[[GetOwnProperty]] as defined in § 3.9.1 [[GetOwnProperty]].
            //     2. Set instance.[[Set]] as defined in § 3.9.2 [[Set]].
            //     3. Set instance.[[DefineOwnProperty]] as defined in § 3.9.3 [[DefineOwnProperty]].
            //     4. Set instance.[[Delete]] as defined in § 3.9.4 [[Delete]].
            //     5. Set instance.[[PreventExtensions]] as defined in § 3.9.5 [[PreventExtensions]].
            //     6. Set instance.[[OwnPropertyKeys]] as defined in § 3.9.6 [[OwnPropertyKeys]].
            // 14. Return instance.
            // NB: The realm retains the global object.
        }
    "#}
}

// https://webidl.spec.whatwg.org/#create-an-interface-prototype-object
fn create_an_interface_prototype_object(
    interface: &Interface<'_>,
    parent: &Expr,
    constant_count: usize,
    named_properties: bool,
) -> Source {
    let qualified_name = interface.idl.qualified_name();
    let class_string = Literal(&qualified_name);
    let set_prototype = if named_properties {
        rust! {r#"
            let proto = crate::bindings::intrinsics::named_properties_object(vm, realm, INTERFACE_NAME);
            prototype.set_prototype(vm, Some(proto));
        "#}
    } else if interface.inheritance.error_prototype {
        rust!("prototype.set_prototype(vm, Some(realm.intrinsics().error_prototype(vm)));")
    } else {
        let arguments = Arguments::new([
            Expr::new("vm"),
            Expr::new("realm"),
            Expr::new("prototype"),
            parent.clone(),
        ]);
        rust!("interface::set_interface_prototype_object_prototype$arguments;")
    };
    let mut unscopables = Source::default();
    let mut names = Source::default();
    for (name, layout) in interface.property_layouts().filter(|(_, layout)| layout.unscopable) {
        let id = Literal(name);
        names.append(
            &layout
                .exposure
                .guard(interface.idl.name, name, rust!("unscopable_names.push($id);")),
        );
    }
    if !names.is_empty() {
        unscopables = rust! {r#"
            let mut unscopable_names = Vec::new();
            $names
            interface::define_unscopables(vm, realm, prototype, &unscopable_names);
        "#};
    }
    let (attributes, operations, collections) = if interface.idl.extended_attributes.contains("Global") {
        (Source::default(), Source::default(), &Collections::default())
    } else {
        (
            define_the_attributes(interface, Site::Prototype),
            define_the_operations(interface, Site::Prototype),
            &interface.collections,
        )
    };
    let Collections {
        stringifier,
        iterable,
        async_iterable,
        ..
    } = collections;
    let constants = if constant_count > 0 {
        rust!("interface::define_constants(vm, prototype, &CONSTANTS);")
    } else {
        Source::default()
    };

    rust! {r#"
        // https://webidl.spec.whatwg.org/#create-an-interface-prototype-object
        pub(crate) fn initialize_prototype(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {
            // 1. Let proto be null.
            // 2. If interface is declared with the [Global] extended attribute, and interface supports named
            //    properties, then set proto to the result of creating a named properties object for interface and realm.
            // 3. Otherwise, if interface is declared to inherit from another interface, then set proto to the interface
            //    prototype object in realm of that inherited interface.
            // 4. Otherwise, if interface is the DOMException interface, then set proto to
            //    realm.[[Intrinsics]].[[%Error.prototype%]].
            // 5. Otherwise, set proto to realm.[[Intrinsics]].[[%Object.prototype%]].
            // 6. Assert: proto is an Object.
            $set_prototype

            // 7. Let interfaceProtoObj be null.
            // 8. If realm’s is global prototype chain mutable is true, then:
            //     1. Set interfaceProtoObj to OrdinaryObjectCreate(proto).
            // NB: LibWeb realms use the default value of false.
            // 9. Otherwise, if interface is declared with the [Global] extended attribute, or interface is in the
            //    set of inherited interfaces of an interface that is declared with the [Global] extended
            //    attribute, then:
            //     1. Set interfaceProtoObj to MakeBasicObject(« [[Prototype]], [[Extensible]] »).
            //     2. Set interfaceProtoObj.[[Prototype]] to proto.
            //     3. Set the internal methods of interfaceProtoObj which are specific to immutable prototype exotic
            //        objects to the definitions specified in ECMA-262 Immutable prototype exotic objects.
            // 10. Otherwise, set interfaceProtoObj to OrdinaryObjectCreate(proto).
            // NB: The runtime allocates the prototype with the immutability flag from its host class.

            // 11. If interface has any member declared with the [Unscopable] extended attribute, then:
            //     1. Let unscopableObject be OrdinaryObjectCreate(null).
            //     2. For each exposed member member of interface that is declared with the [Unscopable]
            //        extended attribute:
            //         1. Let id be member’s identifier.
            //         2. Perform ! CreateDataPropertyOrThrow(unscopableObject, id, true).
            //     3. Let desc be the PropertyDescriptor{[[Value]]: unscopableObject, [[Writable]]: false,
            //        [[Enumerable]]: false, [[Configurable]]: true}.
            //     4. Perform ! DefinePropertyOrThrow(interfaceProtoObj, %Symbol.unscopables%, desc).
            $unscopables

            // 12. If interface is not declared with the [Global] extended attribute, then:
            //     1. Define the regular attributes of interface on interfaceProtoObj given realm.
            $attributes
            //     2. Define the regular operations of interface on interfaceProtoObj given realm.
            $operations
            $stringifier
            //     3. Define the iteration methods of interface on interfaceProtoObj given realm.
            $iterable
            //     4. Define the asynchronous iteration methods of interface on interfaceProtoObj given realm.
            $async_iterable

            // 13. Define the constants of interface on interfaceProtoObj given realm.
            $constants
            interface::define_to_string_tag(vm, prototype, $class_string);

            // 14. If the [LegacyNoInterfaceObject] extended attribute was not specified on interface, then:
            //     1. Let constructor be the interface object of interface in realm.
            //     2. Let desc be the PropertyDescriptor{[[Writable]]: true, [[Enumerable]]: false, [[Configurable]]: true,
            //        [[Value]]: constructor}.
            //     3. Perform ! DefinePropertyOrThrow(interfaceProtoObj, "constructor", desc).
            // 15. Return interfaceProtoObj.
            // NB: The runtime installs the constructor after initializing both objects.
        }
    "#}
}

// https://webidl.spec.whatwg.org/#create-an-interface-object
fn create_an_interface_object(
    mapper: &TypeMapper<'_, '_>,
    interface: &Interface<'_>,
    parent: &Expr,
    constant_count: usize,
) -> Result<Source, String> {
    // 1. Let steps be I’s overridden constructor steps if they exist, or the following steps otherwise:
    let constructors = &interface.constructors;
    let parameters: Vec<_> = constructors.iter().map(|constructor| constructor.parameters).collect();
    let steps = if !constructors.is_empty() {
        let prepare = rust! {r#"
            //     1. If I was not declared with a constructor operation, then throw a TypeError.
            //     2. If NewTarget is undefined, then throw a TypeError.
            // NB: The shared [[Call]] and [[Construct]] hooks check these conditions before entering this function.

            //     3. Let args be the passed arguments.
            //     4. Let n be the size of args.
            //     5. Let id be the identifier of interface I.
            let realm = vm.current_realm().expect("a construction runs in a realm");

            //     6. Compute the effective overload set for constructors with identifier id on interface I and with
            //        argument count n, and let S be the result.
            //     7. Let <constructor, values> be the result of passing S and args to the overload resolution algorithm.
        "#};
        let mut calls = Vec::new();
        for constructor in constructors {
            let method = &constructor.method;
            let arguments = Arguments::new(
                [Expr::new("cx")]
                    .into_iter()
                    .chain(constructor.arguments.iter().cloned()),
            );
            let brands = &constructor.brands;
            calls.push(rust! {r#"
                //     8. Let object be the result of internally creating a new object implementing I, with realm and NewTarget.
                let prototype = interface::prototype_from_new_target(vm, new_target, INTERFACE_NAME)?;
                let cx = crate::bindings::CallContext::new(vm, realm);

                //     9. Perform the constructor steps of constructor with object as this and values as the argument values.
                cx.with_brand(|cx| {
                    $brands
                    $method$arguments
                })
                .map(|implementation| (prototype, implementation))
                .or_throw(cx.vm())
            "#});
        }
        let dispatch = overload_resolution_algorithm(mapper.model, mapper, &parameters, interface.idl.name, &calls)?;
        let initialize_event = if interface.layout.event.is_some() {
            rust! {r#"
                let implementation: interface::Ref<Implementation> =
                    interface::ConstructedObject::into_object(implementation, vm);
                // https://dom.spec.whatwg.org/#dom-event-istrusted
                // When an event is created the attribute must be initialized to false.
                <Implementation as crate::dom::event::EventInterface>::event(&implementation)
                    .core()
                    .set_is_trusted(false);
            "#}
        } else {
            Source::default()
        };
        rust! {r#"
            // https://webidl.spec.whatwg.org/#create-an-interface-object
            fn construct(vm: &Vm, new_target: Gc<Object>) -> ThrowCompletionOr<Value> {
                $prepare
                let (prototype, implementation) = {
                    $dispatch
                }?;
                $initialize_event

                //     10. Let O be object, converted to a JavaScript value.
                let object = interface::construct_wrapper::<Implementation>(vm, realm, prototype, implementation);
                let o = Value::from_object(object);

                //     11. Assert: O is an object that implements I.
                //     12. Assert: O.[[Realm]] is realm.
                // NB: construct_wrapper creates the wrapper of Implementation in realm.

                //     13. Return O.
                Ok(o)
            }

            pub(crate) unsafe extern "C" fn interface_object_construct_steps(
                _constructor: *mut core::ffi::c_void,
                new_target: *mut core::ffi::c_void,
            ) -> libjs_rust::api::RawNativeFunctionResult {
                // SAFETY: The runtime passes the new target of the construction.
                let (vm, new_target) = unsafe { interface::construct_arguments(new_target) };
                libjs_rust::api::RawNativeFunctionResult::from_completion(construct(vm, new_target))
            }
        "#}
    } else {
        Source::default()
    };

    // 2. Let constructorProto be realm.[[Intrinsics]].[[%Function.prototype%]].
    // 3. If I inherits from some other interface P, then set constructorProto to the interface object of P in realm.
    // NB: The runtime selects the prototype from the inherited interface ID.
    let constructor_proto = parent.clone();

    // 4. Let length be 0.
    let mut length = 0_usize;

    // 5. If I was declared with a constructor operation, then
    if !constructors.is_empty() {
        //     1. Compute the effective overload set for constructors with identifier id on interface I and with argument
        //        count 0, and let S be the result.
        let s = compute_the_effective_overload_set(&parameters, 0);

        //     2. Set length to the length of the shortest type list of the entries in S.
        length = s.iter().map(|entry| entry.types.len()).min().unwrap();
    }

    let arguments = Arguments::new([
        Expr::new("vm"),
        Expr::new("realm"),
        Expr::new("constructor"),
        Expr::new(format!("{:?}", interface.idl.name)),
        Expr::new(length.to_string()),
        Expr::new("INTERFACE_NAME"),
        constructor_proto,
    ]);
    let attributes = define_the_attributes(interface, Site::Constructor);
    let operations = define_the_operations(interface, Site::Constructor);
    let constants = if constant_count > 0 {
        rust!("interface::define_constants(vm, constructor, &CONSTANTS);")
    } else {
        Source::default()
    };

    Ok(rust! {r#"
        $steps
        // https://webidl.spec.whatwg.org/#create-an-interface-object
        pub(crate) fn initialize_constructor(vm: &Vm, realm: Gc<Realm>, constructor: Gc<Object>) {
            // 6. Let F be CreateBuiltinFunction(steps, length, id, « [[Unforgeables]] », realm, constructorProto).
            // NB: The runtime supplies the function and the interface prototype object.

            // 7. Let unforgeables be OrdinaryObjectCreate(null).
            // 8. Define the unforgeable regular operations of I on unforgeables, given realm.
            // 9. Define the unforgeable regular attributes of I on unforgeables, given realm.
            // 10. Set F.[[Unforgeables]] to unforgeables.
            // NB: The runtime caches these functions in the realm and installs them on each new wrapper.
            // Note: this object is never exposed to user code. It exists only to ensure all instances of an interface
            //       with an unforgeable member use the same JavaScript function objects for attribute getters, attribute
            //       setters and operation functions.

            // 11. Let proto be the result of creating an interface prototype object of interface I in realm.
            // 12. Perform ! DefinePropertyOrThrow(F, "prototype", PropertyDescriptor{[[Value]]: proto,
            //     [[Writable]]: false, [[Enumerable]]: false, [[Configurable]]: false}).
            interface::define_interface_object_properties$arguments;

            // 13. Define the constants of interface I on F given realm.
            $constants
            // 14. Define the static attributes of interface I on F given realm.
            $attributes
            // 15. Define the static operations of interface I on F given realm.
            $operations
            // 16. Return F.
            // NB: The runtime retains the initialized function in realm.
        }
    "#})
}

// https://webidl.spec.whatwg.org/#create-a-namespace-object
fn create_a_namespace_object(interface: &Interface<'_>, constant_count: usize) -> Source {
    let name = Literal(interface.idl.name);
    let attributes = define_the_attributes(interface, Site::Namespace);
    let operations = define_the_operations(interface, Site::Namespace);
    let constants = if constant_count > 0 {
        rust!("interface::define_constants(vm, object, &CONSTANTS);")
    } else {
        Source::default()
    };
    let initialize = if interface.idl.extended_attributes.contains("WithInitializer") {
        rust!("CallContext::new(vm, realm).with_brand(|cx| Implementation::initialize(cx, object));")
    } else {
        Source::default()
    };
    rust! {r#"
        // https://webidl.spec.whatwg.org/#create-a-namespace-object
        pub(crate) fn initialize_namespace(vm: &Vm, realm: Gc<Realm>, object: Gc<Object>) {
            // 1. Let namespaceObject be OrdinaryObjectCreate(realm.[[Intrinsics]].[[%Object.prototype%]]).
            // NB: The runtime passes the new namespace object to this initializer.
            interface::define_to_string_tag(vm, object, $name);

            // 2. Define the regular attributes of namespace on namespaceObject given realm.
            $attributes
            // 3. Define the regular operations of namespace on namespaceObject given realm.
            $operations
            // 4. Define the constants of namespace on namespaceObject given realm.
            $constants
            $initialize

            // 5. For each exposed interface interface which has the [LegacyNamespace] extended attribute with the
            //    identifier of namespace as its argument,
            //     1. Let id be interface’s identifier.
            //     2. Let interfaceObject be the result of creating an interface object for interface with id in realm.
            //     3. Perform DefineMethodProperty(namespaceObject, id, interfaceObject, false).
            // 6. Return namespaceObject.
            // NB: The runtime installs the interface objects as lazy intrinsic accessors.
        }
    "#}
}

#[cfg(test)]
mod tests {
    use crate::emit::Bindings;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};

    fn emit(text: &str) -> String {
        let modules = [Module::parse(SourceFile {
            path: "DOM/Example.idl".into(),
            text: text.into(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        Bindings::new(&model).interface("Example").unwrap().into_string()
    }

    #[test]
    fn empty_interface_has_no_constructor_steps_or_receiver() {
        let module = emit("[ImplementedIn=Rust] interface Example {};");
        assert!(module.contains("use crate::dom::example::Example as Implementation;"));
        assert!(module.contains("pub(crate) const INTERFACE_NAME: u16 = 1;"));
        assert!(module.contains("&super::wrapper_classes::EXAMPLE"));
        assert!(module.contains("interface::set_interface_prototype_object_prototype(vm, realm, prototype, None);"));
        assert!(!module.contains("interface_object_construct_steps"));
        assert!(!module.contains("this_implementation"));
        assert!(!module.contains("web_native!("));
    }

    #[test]
    fn legacy_namespace_is_part_of_the_interface_prototype_class_string() {
        let module = emit("[ImplementedIn=Rust, Exposed=*, LegacyNamespace=Group] interface Example {};");
        assert!(module.contains(r#"define_to_string_tag(vm, prototype, "Group.Example")"#));
        assert!(module.contains("pub(crate) mod example {"));
    }

    #[test]
    fn attributes_are_installed_before_operations() {
        let module = emit(
            "
            [ImplementedIn=Rust] interface Parent {};
            [ImplementedIn=Rust] interface Example : Parent {
                constructor();
                undefined run(long count);
                attribute DOMString key;
                readonly attribute long value;
            };",
        );
        assert!(module.contains("fn run_function("));
        assert!(module.contains("Some(super::parent::INTERFACE_NAME)"));
        assert!(module.contains("web_native!(key_getter), web_native!(key_setter)"));
        assert!(module.contains("web_native!(value_getter), None"));
        assert!(module.contains("web_native!(run_function), 1"));
        assert!(module.rfind("define_attribute").unwrap() < module.find("define_operation").unwrap());
        assert!(module.contains("fn interface_object_construct_steps("));
        assert!(module.contains("Implementation::construct(cx)"));
    }

    #[test]
    fn static_calls_use_the_current_realm_and_pass_only_the_context_and_arguments() {
        let module = emit(
            "
            [ImplementedIn=Rust] interface Example {
                static undefined create(long value);
                static readonly attribute boolean enabled;
            };",
        );
        let getter = module.split_once("fn enabled_getter(").unwrap().1;
        assert!(getter.contains("vm.current_realm()"));
        assert!(getter.contains("Implementation::enabled(cx)"));
        let code = module.split_once("fn static_create_function(").unwrap().1;
        let realm = code.find("vm.current_realm()").unwrap();
        let conversion = code.find("let idl_value =").unwrap();
        let call = code.find("Implementation::create(cx, idl_value)").unwrap();
        assert!(realm < conversion && conversion < call);
        let attribute = module
            .find(r#"define_attribute(vm, realm, constructor, "enabled""#)
            .unwrap();
        let operation = module
            .find(r#"define_operation(vm, realm, constructor, "create""#)
            .unwrap();
        assert!(attribute < operation);
        assert!(!module.contains("this_implementation"));
        assert!(!module.contains("SecurityCheckType::"));
    }

    #[test]
    fn namespace_initialization_runs_after_installing_its_regular_members() {
        let module =
            emit("[ImplementedIn=Rust, WithInitializer] namespace Example { DOMString escape(DOMString s); };");
        assert!(module.contains("pub(crate) fn initialize_namespace("));
        let operation = module.find(r#"define_operation(vm, realm, object, "escape""#).unwrap();
        let initializer = module.find("Implementation::initialize(cx, object)").unwrap();
        assert!(operation < initializer);
        assert!(!module.contains("initialize_constructor"));
        assert!(!module.contains("this_implementation"));
        assert!(!module.contains("impl Interface"));
    }

    #[test]
    fn leaf_receivers_share_the_checked_implementation() {
        let module = emit("[ImplementedIn=Rust] interface Example { readonly attribute long value; };");
        assert!(module.contains("unsafe impl LeafInterface for Implementation {}"));
        assert!(module.contains("Implementation::this_implementation(vm,"));
        assert!(!module.contains("fn this_implementation("));
        assert!(!module.contains("interface::implementation_of(object)"));
    }

    #[test]
    fn receivers_follow_each_intermediate_parent() {
        let module = emit(
            "
            [ImplementedIn=Rust] interface Example { readonly attribute long value; };
            [ImplementedIn=Rust] interface Derived : Example {};
            [ImplementedIn=Rust] interface Leaf : Derived {};
        ",
        );
        assert!(module.contains("<Leaf as Inherits<Derived>>::PARENT_IS_AT_START"));
        assert!(module.contains("<Derived as Inherits<Implementation>>::PARENT_IS_AT_START"));
        assert!(module.contains("const _: () = assert!(SUBCLASSES_SHARE_LAYOUT);"));
        assert!(module.contains("unsafe { Receiver::from_wrapper(object) }"));
        assert!(module.contains("AD-HOC: Bindings use the receiver’s realm"));
        assert!(!module.contains("impl LeafInterface"));
        assert!(!module.contains("implementation_if::<"));
    }

    #[test]
    fn constants_share_one_table_and_need_no_receiver() {
        let module =
            emit("[ImplementedIn=Rust] interface Example { const long FIRST = -1; const long SECOND = 255; };");
        assert_eq!(module.matches("static CONSTANTS: [(&str, f64); 2]").count(), 1);
        assert!(module.contains(r#"("FIRST", -1.0),"#));
        assert!(module.contains(r#"("SECOND", 255.0),"#));
        assert!(module.contains("interface::define_constants(vm, prototype, &CONSTANTS);"));
        assert!(module.contains("interface::define_constants(vm, constructor, &CONSTANTS);"));
        assert!(!module.contains("this_implementation"));
        assert!(!module.contains("web_native!("));
    }

    #[test]
    fn constructor_reads_prototype_after_converting_arguments() {
        let module = emit("[ImplementedIn=Rust] interface Example { constructor(DOMString name); };");
        let lookup = module.find("interface::prototype_from_new_target(").unwrap();
        let conversion = module.find("let idl_name =").unwrap();
        let call = module.find("Implementation::construct(cx, idl_name)").unwrap();
        assert!(conversion < lookup && lookup < call);
        assert!(module.contains(r#"constructor, "Example", 1, INTERFACE_NAME, None"#));
    }
}
