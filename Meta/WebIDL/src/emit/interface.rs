/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod layout;
mod properties;

pub use properties::Exposure;
use properties::{Registrations, Site, registrations};

use super::{Arguments, Expr, Ident, Literal, Path, Source, Type, rust};
use crate::bindings::layout::Layout;
use crate::inheritance::Inheritance;

pub struct Interface<'a> {
    pub module: Ident,
    pub namespace: Option<Namespace>,
    pub name: &'a str,
    pub qualified_name: String,
    pub implementation: Path,
    pub id: u16,
    pub wrapper: Ident,
    pub inheritance: Inheritance,
    pub layout: Layout,
    pub collections: Collections,
    pub imports: Source,
    pub natives: Source,
    pub properties: Vec<Property<'a>>,
    pub constructor: Option<Constructor>,
}

#[derive(Default)]
pub struct Collections {
    pub stringifier: Source,
    pub indexed: Source,
    pub iterable: Source,
    pub async_iterable: Source,
    pub unforgeable: Source,
    pub has_receiver: bool,
    pub converts_value: bool,
}

pub struct Namespace {
    pub with_initializer: bool,
}

pub enum Constructor {
    Single {
        brands: Source,
        method: Ident,
        length: usize,
        conversions: Source,
        arguments: Vec<Expr>,
    },
    Overloaded {
        length: usize,
        dispatch: Source,
    },
}

pub enum Property<'a> {
    Constant {
        name: &'a str,
        value: i128,
    },
    Reflected {
        number: usize,
    },
    UnimplementedAttribute {
        name: &'a str,
    },
    UnimplementedOperation {
        name: &'a str,
    },
    Attribute {
        is_static: bool,
        exposure: Exposure,
        name: &'a str,
        getter: Ident,
        setter: Option<Ident>,
    },
    Operation {
        is_static: bool,
        exposure: Exposure,
        name: &'a str,
        function: Ident,
        length: usize,
    },
}

pub fn interface(interface: &Interface<'_>) -> Source {
    let module = &interface.module;
    let name = Literal(interface.name);
    let id = usize::from(interface.id);
    let wrapper = &interface.wrapper;
    let implementation = &interface.implementation;
    let mut imports = interface.imports.clone();
    if !imports.is_empty() {
        imports.line(0);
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

    if let Some(namespace) = &interface.namespace {
        let initialize = create_a_namespace_object(interface, namespace, count);
        return rust! {r#"
            pub(crate) mod $module {
                use libjs_rust::api::{Gc, Object, Realm, ThrowCompletionOr, Value, Vm};

                $imports
                use crate::bindings::CallContext;
                use crate::bindings::interface;
                use crate::bindings::world_boundary::web_native;
                use $implementation as Implementation;
                $constants

                $natives

                $initialize
            }
        "#};
    }

    let needs_context = interface.collections.has_receiver
        || interface
            .properties
            .iter()
            .any(|property| matches!(property, Property::Attribute { .. } | Property::Operation { .. }));
    let has_natives =
        needs_context || !interface.collections.iterable.is_empty() || !interface.collections.async_iterable.is_empty();
    let has_receiver = interface.collections.has_receiver
        || interface.properties.iter().any(|property| {
            matches!(
                property,
                Property::Attribute { is_static: false, .. } | Property::Operation { is_static: false, .. }
            )
        });
    let result_types = if needs_context || interface.collections.converts_value || interface.constructor.is_some() {
        rust!("use libjs_rust::api::{ThrowCompletionOr, Value};")
    } else {
        Source::default()
    };
    let mut binding_imports = Source::default();
    if needs_context {
        binding_imports.append(&rust!("use crate::bindings::CallContext;"));
    }
    binding_imports.append(&rust!(
        "use crate::bindings::interface::{self, Interface, Wrapped, cell_class};"
    ));
    if has_receiver {
        binding_imports.append(&rust!(
            "use crate::bindings::interface::{Ref, SecurityCheckType, this_object};"
        ));
    }
    if has_natives {
        binding_imports.append(&rust!("use crate::bindings::world_boundary::web_native;"));
    }

    let mut methods = Source::default();
    if let Some(event) = &interface.layout.event {
        methods.append(&layout::event_interface(event));
        methods.line(0);
    }
    let direct_getters = layout::direct_getters(interface);
    if !direct_getters.is_empty() {
        methods.append(&direct_getters);
        methods.line(0);
    }
    if has_receiver {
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
        } else {
            (
                receiver(interface),
                Type::new("Receiver"),
                Expr::new("receiver_of(object)"),
            )
        };
        if !receiver.is_empty() {
            methods.append(&receiver);
            methods.line(0);
        }
        let check = if interface.layout.location {
            rust!("interface::perform_a_security_check(vm, Value::from_object(object), identifier, check_type)?;")
        } else if interface.layout.event.is_some() && !interface.inheritance.descendants.is_empty() {
            rust!("// SAFETY: this_object checked that the wrapper is of this event interface or a descendant.")
        } else {
            Source::default()
        };
        methods.append(&rust! {r#"
            fn this_implementation<'vm>(
                vm: &'vm Vm,
                identifier: &str,
                check_type: SecurityCheckType,
            ) -> ThrowCompletionOr<($ty, CallContext<'vm>)> {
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

        "#});
        methods.line(0);
    }
    if !natives.is_empty() {
        methods.append(natives);
        methods.line(0);
    }
    let unforgeable = &interface.collections.unforgeable;
    if !interface.layout.unforgeable.is_empty() || !unforgeable.is_empty() {
        let Registrations { attributes, operations } = registrations(interface, Site::Unforgeable);
        methods.append(&rust! {r#"
            pub(crate) fn define_unforgeable_members(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {
                $attributes
                $operations
                $unforgeable
            }
        "#});
        methods.line(0);
    }
    let prototype = create_an_interface_prototype_object(interface, &parent, count);
    let object = create_an_interface_object(interface, &parent, count);
    rust! {r#"
        pub(crate) mod $module {
            use libjs_rust::api::{EmbedderClass, Gc, JSHostClass, Object, Realm, Vm};
            $result_types

            $imports
            $binding_imports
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
    "#}
}

fn receiver(interface: &Interface<'_>) -> Source {
    let name = Ident::new(interface.name);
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

// https://webidl.spec.whatwg.org/#create-an-interface-prototype-object
fn create_an_interface_prototype_object(interface: &Interface<'_>, parent: &Expr, constant_count: usize) -> Source {
    let class_string = Literal(&interface.qualified_name);
    let set_prototype = if interface.inheritance.error_prototype {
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
    let Registrations { attributes, operations } = registrations(interface, Site::Prototype);
    let Collections {
        stringifier,
        indexed,
        iterable,
        async_iterable,
        ..
    } = &interface.collections;
    let constants = if constant_count > 0 {
        rust!("interface::define_constants(vm, prototype, &CONSTANTS);")
    } else {
        Source::default()
    };

    rust! {r#"
        // https://webidl.spec.whatwg.org/#create-an-interface-prototype-object
        pub(crate) fn initialize_prototype(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {
            // 1. Let proto be null.
            // FIXME: 2. If interface is declared with the [Global] extended attribute, and interface supports named
            //           properties, then set proto to the result of creating a named properties object for interface and realm.
            // 3. Otherwise, if interface is declared to inherit from another interface, then set proto to the interface
            //    prototype object in realm of that inherited interface.
            // 4. Otherwise, if interface is the DOMException interface, then set proto to
            //    realm.[[Intrinsics]].[[%Error.prototype%]].
            // 5. Otherwise, set proto to realm.[[Intrinsics]].[[%Object.prototype%]].
            // 6. Assert: proto is an Object.
            $set_prototype

            // 7. Let interfaceProtoObj be null.
            // FIXME: 8. If realm’s is global prototype chain mutable is true, then:
            // FIXME:     1. Set interfaceProtoObj to OrdinaryObjectCreate(proto).
            // FIXME: 9. Otherwise, if interface is declared with the [Global] extended attribute, or interface is in the
            //           set of inherited interfaces of an interface that is declared with the [Global] extended
            //           attribute, then:
            // FIXME:     1. Set interfaceProtoObj to MakeBasicObject(« [[Prototype]], [[Extensible]] »).
            // FIXME:     2. Set interfaceProtoObj.[[Prototype]] to proto.
            // FIXME:     3. Set the internal methods of interfaceProtoObj which are specific to immutable prototype exotic
            //               objects to the definitions specified in ECMA-262 Immutable prototype exotic objects.
            // 10. Otherwise, set interfaceProtoObj to OrdinaryObjectCreate(proto).
            // NB: The runtime has already allocated the prototype object.

            // FIXME: 11. If interface has any member declared with the [Unscopable] extended attribute, then:
            // FIXME:     1. Let unscopableObject be OrdinaryObjectCreate(null).
            // FIXME:     2. For each exposed member member of interface that is declared with the [Unscopable]
            //               extended attribute:
            // FIXME:         1. Let id be member’s identifier.
            // FIXME:         2. Perform ! CreateDataPropertyOrThrow(unscopableObject, id, true).
            // FIXME:     3. Let desc be the PropertyDescriptor{[[Value]]: unscopableObject, [[Writable]]: false,
            //               [[Enumerable]]: false, [[Configurable]]: true}.
            // FIXME:     4. Perform ! DefinePropertyOrThrow(interfaceProtoObj, %Symbol.unscopables%, desc).

            // 12. If interface is not declared with the [Global] extended attribute, then:
            //     1. Define the regular attributes of interface on interfaceProtoObj given realm.
            $attributes
            //     2. Define the regular operations of interface on interfaceProtoObj given realm.
            $operations
            $stringifier
            $indexed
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
fn create_an_interface_object(interface: &Interface<'_>, parent: &Expr, constant_count: usize) -> Source {
    // 1. Let steps be I’s overridden constructor steps if they exist, or the following steps otherwise:
    let steps = if let Some(constructor) = &interface.constructor {
        let lookup = rust! {r#"
            let realm = vm.current_realm().expect("a construction runs in a realm");
            let prototype = interface::prototype_from_new_target(vm, new_target, INTERFACE_NAME)?;
        "#};
        let (resolve, create, invoke) = match constructor {
            Constructor::Single {
                brands,
                method,
                arguments,
                conversions,
                ..
            } => {
                let (resolve, create) = if arguments.is_empty() {
                    (rust!("// NB: The only constructor takes no arguments."), lookup)
                } else {
                    let resolve = rust! {r#"
                        // AD-HOC: LibWeb reads newTarget.prototype before checking and converting the arguments.
                        $lookup
                        $conversions
                    "#};
                    (resolve, Source::default())
                };
                let arguments = Arguments::new([Expr::new("cx")].into_iter().chain(arguments.iter().cloned()));
                let invoke = if brands.is_empty() {
                    rust! {r#"
                        let implementation = cx
                            .with_brand(|cx| Implementation::$method$arguments)
                            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
                    "#}
                } else {
                    rust! {r#"
                        let implementation = cx
                            .with_brand(|cx| {
                                $brands
                                Implementation::$method$arguments
                            })
                            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
                    "#}
                };
                (resolve, create, invoke)
            }
            Constructor::Overloaded { dispatch, .. } => {
                let resolve = rust! {r#"
                    // AD-HOC: LibWeb reads newTarget.prototype before checking and converting the arguments.
                    $lookup
                "#};
                let invoke = rust! {r#"
                    let implementation = {
                        $dispatch
                    }?;
                "#};
                (resolve, Source::default(), invoke)
            }
        };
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
                // 1. If I was not declared with a constructor operation, then throw a TypeError.
                // 2. If NewTarget is undefined, then throw a TypeError.
                // NB: The shared [[Call]] and [[Construct]] hooks check these conditions before entering this function.

                // 3. Let args be the passed arguments.
                // 4. Let n be the size of args.
                // 5. Let id be the identifier of interface I.
                // 6. Compute the effective overload set for constructors with identifier id on interface I and with
                //    argument count n, and let S be the result.
                // 7. Let <constructor, values> be the result of passing S and args to the overload resolution algorithm.
                $resolve

                // 8. Let object be the result of internally creating a new object implementing I, with realm and NewTarget.
                $create
                let cx = crate::bindings::CallContext::new(vm, realm);

                // 9. Perform the constructor steps of constructor with object as this and values as the argument values.
                $invoke
                $initialize_event

                // 10. Let O be object, converted to a JavaScript value.
                let object = interface::construct_wrapper::<Implementation>(vm, realm, prototype, implementation);
                let o = Value::from_object(object);

                // 11. Assert: O is an object that implements I.
                // 12. Assert: O.[[Realm]] is realm.
                // NB: construct_wrapper creates the wrapper of Implementation in realm.

                // 13. Return O.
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
    if let Some(constructor) = &interface.constructor {
        // 1. Compute the effective overload set for constructors with identifier id on interface I and with argument
        //    count 0, and let S be the result.
        // 2. Set length to the length of the shortest type list of the entries in S.
        // NB: The binding model computes the length from the effective overload set.
        length = match constructor {
            Constructor::Single { length, .. } | Constructor::Overloaded { length, .. } => *length,
        };
    }

    let arguments = Arguments::new([
        Expr::new("vm"),
        Expr::new("realm"),
        Expr::new("constructor"),
        Expr::new(format!("{:?}", interface.name)),
        Expr::new(length.to_string()),
        Expr::new("INTERFACE_NAME"),
        constructor_proto,
    ]);
    let Registrations { attributes, operations } = registrations(interface, Site::Constructor);
    let constants = if constant_count > 0 {
        rust!("interface::define_constants(vm, constructor, &CONSTANTS);")
    } else {
        Source::default()
    };

    rust! {r#"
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
    "#}
}

// https://webidl.spec.whatwg.org/#create-a-namespace-object
fn create_a_namespace_object(interface: &Interface<'_>, namespace: &Namespace, constant_count: usize) -> Source {
    let name = Literal(interface.name);
    let Registrations { attributes, operations } = registrations(interface, Site::Namespace);
    let constants = if constant_count > 0 {
        rust!("interface::define_constants(vm, object, &CONSTANTS);")
    } else {
        Source::default()
    };
    let initialize = if namespace.with_initializer {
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
    use super::*;

    fn example() -> Interface<'static> {
        Interface {
            module: Ident::new("example"),
            namespace: None,
            name: "Example",
            qualified_name: "Example".into(),
            implementation: Path::new("crate::example::Example"),
            id: 17,
            wrapper: Ident::new("EXAMPLE"),
            inheritance: Inheritance::default(),
            layout: Layout::default(),
            collections: Collections::default(),
            imports: Source::default(),
            natives: Source::default(),
            properties: Vec::new(),
            constructor: None,
        }
    }

    #[test]
    fn empty_interface_has_no_constructor_steps_or_receiver() {
        let module = interface(&example()).into_string();
        assert!(module.contains("use crate::example::Example as Implementation;"));
        assert!(module.contains("pub(crate) const INTERFACE_NAME: u16 = 17;"));
        assert!(module.contains("&super::wrapper_classes::EXAMPLE"));
        assert!(module.contains("interface::set_interface_prototype_object_prototype(vm, realm, prototype, None);"));
        assert!(!module.contains("interface_object_construct_steps"));
        assert!(!module.contains("this_implementation"));
        assert!(!module.contains("web_native"));
    }

    #[test]
    fn legacy_namespace_is_part_of_the_interface_prototype_class_string() {
        use crate::bindings::Bindings;
        use crate::input::SourceFile;
        use crate::resolve::{Model, Module};

        let modules = [Module::parse(SourceFile {
            path: "Example/Item.idl".into(),
            text: "[ImplementedIn=Rust, Exposed=*, LegacyNamespace=Example] interface Item {};".into(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let item = Bindings::new(&model).interface("Item").unwrap();
        let module = interface(&item).into_string();
        assert!(module.contains(r#"define_to_string_tag(vm, prototype, "Example.Item")"#));
        assert!(module.contains("pub(crate) mod item {"));
    }

    #[test]
    fn attributes_are_installed_before_operations() {
        let mut input = example();
        input.constructor = Some(Constructor::Single {
            brands: Source::default(),
            method: Ident::new("construct"),
            length: 0,
            conversions: Source::default(),
            arguments: Vec::new(),
        });
        input.inheritance.parent_id = Some(Path::new("super::parent::INTERFACE_NAME"));
        input.natives = rust!("fn example_native() {}");
        input.properties = vec![
            Property::Operation {
                is_static: false,
                exposure: Exposure::default(),
                name: "run",
                function: Ident::new("run"),
                length: 1,
            },
            Property::Attribute {
                is_static: false,
                exposure: Exposure::default(),
                name: "key",
                getter: Ident::new("key_getter"),
                setter: Some(Ident::new("key_setter")),
            },
            Property::Attribute {
                is_static: false,
                exposure: Exposure::default(),
                name: "value",
                getter: Ident::new("value_getter"),
                setter: None,
            },
        ];
        let module = interface(&input).into_string();
        assert!(module.contains("fn example_native() {}"));
        assert!(module.contains("Some(super::parent::INTERFACE_NAME)"));
        assert!(module.contains("web_native!(key_getter), web_native!(key_setter)"));
        assert!(module.contains("web_native!(value_getter), None"));
        assert!(module.contains("web_native!(run), 1"));
        assert!(module.rfind("define_attribute").unwrap() < module.find("define_operation").unwrap());
        assert!(module.contains("fn interface_object_construct_steps("));
        assert!(module.contains("Implementation::construct(cx)"));
        assert!(!module.contains("AD-HOC:"));
    }

    #[test]
    fn static_calls_use_the_current_realm_and_pass_only_the_context_and_arguments() {
        use crate::emit::Return;
        use crate::emit::Target;
        use crate::emit::member::{Getter, Operation, attribute_getter, create_operation_function};

        let getter = attribute_getter(
            Target::Static("enabled"),
            &Ident::new("enabled_getter"),
            Getter::Method(Path::new("Implementation::enabled"), Return::Convert),
        );
        assert!(getter.as_str().contains("vm.current_realm()"));
        assert!(getter.as_str().contains("Implementation::enabled(cx)"));
        assert!(!getter.as_str().contains("this_implementation("));

        let target = Target::Static("create");
        let mut body = rust!("let value = convert(vm)?;");
        body.append(&crate::emit::member::operation_call(
            target,
            &Path::new("Implementation::create"),
            &[Expr::new("value")],
            &Source::default(),
            Return::Convert,
            false,
        ));
        let (operation, _) = create_operation_function(
            target,
            &Ident::new("static_create"),
            &[&[]],
            Operation::Method(body),
            false,
        );
        let code = operation.as_str();
        let realm = code.find("vm.current_realm()").unwrap();
        let conversion = code.find("let value = convert(vm)?;").unwrap();
        let call = code.find("Implementation::create(cx, value)").unwrap();
        assert!(realm < conversion && conversion < call);
        assert!(!code.contains("this_implementation("));
    }

    #[test]
    fn static_members_are_installed_on_the_constructor_without_a_receiver() {
        let mut input = example();
        input.properties = vec![
            Property::Operation {
                is_static: true,
                exposure: Exposure::default(),
                name: "create",
                function: Ident::new("static_create"),
                length: 1,
            },
            Property::Attribute {
                is_static: true,
                exposure: Exposure::default(),
                name: "enabled",
                getter: Ident::new("enabled_getter"),
                setter: None,
            },
        ];
        let module = interface(&input).into_string();
        let attribute = module
            .find(r#"define_attribute(vm, realm, constructor, "enabled""#)
            .unwrap();
        let operation = module
            .find(r#"define_operation(vm, realm, constructor, "create""#)
            .unwrap();
        assert!(attribute < operation);
        assert!(!module.contains("this_implementation"));
        assert!(!module.contains("SecurityCheckType"));
    }

    #[test]
    fn namespace_initialization_runs_after_installing_its_regular_members() {
        let mut input = example();
        input.namespace = Some(Namespace { with_initializer: true });
        input.properties.push(Property::Operation {
            is_static: false,
            exposure: Exposure::default(),
            name: "escape",
            function: Ident::new("escape_function"),
            length: 1,
        });
        let module = interface(&input).into_string();
        assert!(module.contains("pub(crate) fn initialize_namespace("));
        let operation = module.find(r#"define_operation(vm, realm, object, "escape""#).unwrap();
        let initializer = module.find("Implementation::initialize(cx, object)").unwrap();
        assert!(operation < initializer);
        assert!(!module.contains("initialize_constructor"));
        assert!(!module.contains("this_implementation"));
        assert!(!module.contains("impl Interface"));
    }

    #[test]
    fn receivers_follow_each_intermediate_parent() {
        let mut input = example();
        input.inheritance.descendants.push(crate::inheritance::Descendant {
            name: Ident::new("Leaf"),
            implementation: Path::new("crate::example::Leaf"),
            intermediate_parents: vec![Path::new("crate::example::Derived")],
        });
        input.properties.push(Property::Attribute {
            is_static: false,
            exposure: Exposure::default(),
            name: "value",
            getter: Ident::new("value_getter"),
            setter: None,
        });
        let module = interface(&input).into_string();
        assert!(module.contains("Leaf(Ref<crate::example::Leaf>)"));
        assert!(module.contains("interface::implementation_if::<crate::example::Leaf>(object)"));
        assert!(module.contains("let object: &crate::example::Derived = Inherits::parent(object);"));
        assert_eq!(module.matches("Inherits::parent(object)").count(), 2);
    }

    #[test]
    fn constants_share_one_table_and_need_no_receiver() {
        let mut input = example();
        input.properties = vec![
            Property::Constant {
                name: "FIRST",
                value: -1,
            },
            Property::Constant {
                name: "SECOND",
                value: 255,
            },
        ];
        let module = interface(&input).into_string();
        assert_eq!(module.matches("static CONSTANTS: [(&str, f64); 2]").count(), 1);
        assert!(module.contains(r#"("FIRST", -1.0),"#));
        assert!(module.contains(r#"("SECOND", 255.0),"#));
        assert!(module.contains("interface::define_constants(vm, prototype, &CONSTANTS);"));
        assert!(module.contains("interface::define_constants(vm, constructor, &CONSTANTS);"));
        assert!(!module.contains("this_implementation"));
        assert!(!module.contains("web_native"));
    }

    #[test]
    fn unimplemented_attributes_keep_their_slot_and_only_missing_operations_are_recorded() {
        let mut input = example();
        input.properties = vec![
            Property::UnimplementedOperation { name: "missing" },
            Property::UnimplementedOperation { name: "run" },
            Property::UnimplementedAttribute { name: "first" },
            Property::Attribute {
                is_static: false,
                exposure: Exposure::default(),
                name: "second",
                getter: Ident::new("second_getter"),
                setter: None,
            },
            Property::UnimplementedOperation { name: "missing" },
            Property::Operation {
                is_static: false,
                exposure: Exposure::default(),
                name: "run",
                function: Ident::new("run"),
                length: 1,
            },
            Property::Constant { name: "END", value: 0 },
        ];
        let module = interface(&input).into_string();
        assert_eq!(module.matches("define_unimplemented_property").count(), 2);
        let first = module
            .find(r#"define_unimplemented_property(vm, prototype, "first")"#)
            .unwrap();
        let second = module.find("define_attribute(").unwrap();
        let run = module.find("define_operation(").unwrap();
        let missing = module
            .find(r#"define_unimplemented_property(vm, prototype, "missing")"#)
            .unwrap();
        let constants = module.find("define_constants(vm, prototype,").unwrap();
        assert!(first < second && second < run && run < missing && missing < constants);
    }

    #[test]
    fn constructor_reads_prototype_before_converting_arguments() {
        let mut input = example();
        input.constructor = Some(Constructor::Single {
            brands: Source::default(),
            method: Ident::new("construct"),
            length: 1,
            conversions: rust!("let idl_name = to_dom_string(vm, vm.argument(0))?;"),
            arguments: vec![Expr::new("idl_name")],
        });
        let module = interface(&input).into_string();
        let lookup = module.find("interface::prototype_from_new_target(").unwrap();
        let conversion = module.find("let idl_name =").unwrap();
        let call = module.find("Implementation::construct(cx, idl_name)").unwrap();
        assert!(lookup < conversion && conversion < call);
        assert!(module.contains(r#"constructor, "Example", 1, INTERFACE_NAME, None"#));
    }
}
