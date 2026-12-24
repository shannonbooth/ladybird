# Rust Web IDL generator

The generator emits Rust bindings for LibWeb. The normal build still uses
Python for every interface. Run these commands from the Ladybird root.

## Inspect one interface

```sh
cargo build --locked -p webidl
target/debug/webidl --help
target/debug/webidl check
target/debug/webidl generate --output-dir Build/webidl-modules TextEncoder TextDecoder
python3 -B Meta/WebIDL/check_bindings.py Build/webidl-modules
```

Compare `Build/webidl-modules/TextEncoder.rs` with
[TextEncoder.idl](../../Libraries/LibWeb/Encoding/TextEncoder.idl). The module
includes the getter from `TextEncoderCommon`. The checker substitutes just
the requested modules in an isolated Cargo build. Python still supplies
`TextEncoderStream` and the shared definitions.

Use a separate output directory for each selection. The generator renders
every requested module before writing, rejects unexpected files and leaves
unchanged files alone. Naming an ineligible interface fails the request with
an IDL location and a reason.

## Which modules qualify?

The [resolver](src/resolve.rs) reads the entire IDL graph to preserve source
order, mixins, inheritance, exposure and interface IDs. The
[selection check](src/resolve/rust.rs) requires Rust implementations of
the receiver, its direct parent, any ancestor that installs unforgeable
members, and all descendants used in receiver dispatch.

For arguments and results, the generator checks the Rust types needed for
conversion, including descendants. It follows typedefs, dictionary
inheritance, callbacks, unions and generic arguments. For example,
`ReadableStream` can accept an `AbortSignal` through `StreamPipeOptions`
even though generating `AbortSignal` itself requires its parent
`EventTarget`. The getters for `Event.target` and `Event.currentTarget`
return JavaScript values directly via `[ReturnsJSValue]`. Arguments and
setters still need native conversions.

Like Python, the generator registers a regular attribute
or operation marked `[FIXME]` as an unimplemented property. Such a property
requires no native method. For an overload group with implemented methods,
only those methods participate in overload resolution.

```sh
target/debug/webidl coverage > Build/webidl-coverage.json
target/debug/webidl usage > Build/webidl-usage.json
```

Run `target/debug/webidl check` for current totals and undeclared global
names in `[Exposed]`. These names contribute no globals to the exposure
set. The coverage report gives the first reason for each deferral. For
example, `IntersectionObserver` needs `Element` through `IntersectionObserverInit.root`.

## Handwritten Rust APIs

The generator writes the native result type at the call site for most
IDL types. For interfaces with descendants, Rust infers the result from
the handwritten signature. The compiler checks the conversion to JavaScript
but does not verify the exact IDL interface of that result.

For an argument of an interface type with descendants, use `Receiver<T>`
to borrow the base or an enum declared with `interface_family!` to
distinguish concrete types. Both implement `InterfaceArgument<T>` for the
base named in the IDL.

Each `Serializable` implementation must set `STORAGE_IDENTIFIER`. Keep the
identifier stable across releases so existing records remain readable.
Set it to `None` for an interface that does not support storage.

For a `FrozenArray` getter, return a `conversions::FrozenArray`. When the same
list is exposed across reads, store it in `conversions::WorldArrays` and
clear the cache when the list is replaced. This keeps identity stable
within a wrapper world, including calls through the prototype getter.

Implement `is_supported_property_name` alongside `supported_property_names`
for a named getter. The first checks one name, the second enumerates names
in property order. Both must agree even when a supported name is hidden by
an ordinary property.

Use `#[repr(C)]` and `inherits!(DOMPoint, DOMPointReadOnly, point);` for an
embedded parent, or `inherits_event!` for a derived event. The macro checks
the type of the named field, its offset and both GC cell layouts. The
binding registers each concrete wrapper with its native type. A borrowed
receiver checks the actual class against a list of projections through
those fields. It keeps the original cell alive and exposes only the base
implementation.

## Generate and check the full selection

```sh
target/debug/webidl generate --format --output-dir Build/webidl-review --all
python3 -B Meta/WebIDL/check_bindings.py --full Build/webidl-review
python3 -B Meta/WebIDL/compare_properties.py Build/webidl-review
```

The [output writer](src/output.rs) records the inputs, selected modules,
deferral reasons, conversion directions and generated paths in
`manifest.json`. Omit `--format` to inspect the raw template output.

| Directory | Contents |
| --- | --- |
| `modules/` | One file per selected interface or namespace and an index of sources, IDs and host member records |
| `shared/` | Conversions, interface objects, serialization dispatch and Rust wrapper classes |

`--full` checks that the selection and deferrals account for the Python
inventory. It builds `libweb_bindings_rust` under `Build/webidl-check`.
Python supplies the deferred modules, the conversion directions they still
need, the mixed-language bridges and the reflection and event-handler tables.
Omit the directory to generate fresh files for this check. Use a fresh
output directory if a previous run left files that are no longer generated.

The [type mapper](src/types.rs) derives the native call from resolved IDL,
extended attributes and the use of each type. It does not parse handwritten
Rust. Compiling the generated module against LibWeb tests the actual call.
The full build also checks that rustc rejects
[invalid registrations, layouts and call brands](tests/fixtures/invalid_bindings.rs).
Storage, tracing and API implementations remain handwritten. The
[anonymous union module](../../Libraries/LibWeb/Bindings/Rust/src/bindings/anonymous_unions.rs)
re-exports native enums so that a union has the same Rust path wherever it
appears. The original paths still work for Python and handwritten code.

The Rust generator emits consecutive ordinary properties in constant
tables. It evaluates exposure against the interface's possible globals at
generation time and keeps any remaining conditions on the entries.
Special properties split the tables to preserve installation order.

For eligible operations and accessors, the generator emits a
[host member](../../Libraries/LibWeb/Bindings/Rust/src/bindings/host_member.rs)
record. The adapter checks the receiver for ordinary calls. Compiled code
can check the receiver and call the same entry directly. Both paths run
the same Rust function with the checked implementation and its call context.
The checker combines the selected modules’ records with the records for
the remaining Python-generated bindings before registering them with the VM.

The [property comparison](compare_properties.py) checks installation order,
names, lengths, exposure guards, receivers, direct getter layouts, host
records and native dispatch targets. For named special operations and unforgeable members,
the checker derives the expected order from the IDL and adjusts the Python
reference only. For example, `Storage.prototype.getItem` is declared before `clear`.
The shared pair iterator implementation installs `entries`, `keys`, `values`
and `forEach` in that order for both generators.

To compare the ordered inputs, resolved declarations and interface
numbering separately, run the inventory check.

```sh
python3 -B Meta/WebIDL/baseline.py --inventory-only > Build/python-inventory.json
target/debug/webidl inventory > Build/rust-inventory.json
cmp Build/python-inventory.json Build/rust-inventory.json
```

## Compare linked browser behavior

Use a dedicated CMake build directory configured for tests. This command
builds and runs `test-web` on `Text/input/WebIDL/*` with both assemblies,
then restores the Python build. It saves results under the build directory.

```sh
python3 -B Meta/WebIDL/compare_behavior.py --build-dir Build/release --full Build/webidl-review
```

Both runs use Python for deferred modules. Before switching an interface,
exercise its own Web Platform Tests, incremental rebuilds, rollback and
performance. Shared definitions can be transferred separately.

## Check the specification comments

Use a local copy of the **rendered** [Web IDL specification](https://webidl.spec.whatwg.org/).
Match the HTML revision to the checkout of `webidl` used for review. The
initial audit used [fac975b](https://github.com/whatwg/webidl/commit/fac975b6f6c86c94723696d68ab12e367d42091b).

```sh
python3 -B Meta/WebIDL/audit_steps.py Build/webidl/index.html dfn-create-operation-function
python3 -B Meta/WebIDL/check_bindings.py --full Build/webidl-review --spec Build/webidl/index.html
```

Use a bare spec link on the implementing function. Copy the numbered steps
verbatim in order, preserving punctuation, nested numbering and notes.
Mark unimplemented steps with `// FIXME: N. …`. Keep each algorithm in one
function and retain the original numbers in specialized output. The
[template macro](Template/src/lib.rs) handles typed fragments and indentation.
Use `--format` to let rustfmt wrap generated Rust.

Keep [overload resolution](src/emit/overload.rs) separate from the
[operation](src/emit/member.rs) and [constructor](src/emit/interface/objects.rs)
steps. Each overload arm includes the complete sequence of steps for its
call, including the conditional default method steps on ordinary operations.

`--spec` checks the [listed algorithms](audit_steps.py) and each linked
specialization. The runtime checks include nullable, bigint, frozen array
and async sequence conversions, plus async iterator operations. In handwritten
Rust, let the enclosing block supply the indentation of each step. In
templates, indent nested steps by four spaces per level after `// ` or
`// FIXME: `. The checker ignores wrapping within a step and verifies its
nesting, order and text.

Check unnumbered prose, tables and runtime behavior separately. No Rust
receiver currently declares `[Global]` or an `ObservableArray` attribute.
The [global](tests/global.rs) and [property](tests/properties.rs) fixtures
exercise those branches. The live `adoptedStyleSheets` bindings still use
their own storage to keep the document and its other wrapper worlds in sync.

## Iterable and union conversions

[Overload resolution](src/emit/overload.rs) can read an iterator method to
choose a signature. A getter can run script even if it returns `undefined`.
Only [unions](src/emit/declarations/union_from_js.rs) at a distinguishing
argument index need an entry point that accepts a previous lookup. Pass
`Some(None)` for a missing method and `None` if no lookup took place.

An [async sequence](../../Libraries/LibWeb/Bindings/Rust/src/bindings/async_sequence.rs)
keeps the original object, the method and its kind. Opening it calls the
method and wraps a synchronous iterator if needed. The generated element
conversion runs on each next value, so a collection can keep its GC roots
local to that iteration. A frozen array input instead converts all elements
immediately and keeps the resulting frozen JavaScript array.

A union with both `undefined` and a nullable member has distinct `Undefined`
and `Null` variants. For a union of one non-nullable named type and
`undefined`, `MaybeUndefined` preserves the native `Option` representation.
A numeric type paired with `bigint` uses `ToNumeric` once before converting
the resulting primitive.

## Tests

```sh
cargo test --locked -p webidl -p webidl_template
cargo clippy --locked -p webidl -p webidl_template --all-targets -- -D warnings
cargo fmt --check -p webidl -p webidl_template
python3 -B -m unittest discover -s Meta/WebIDL/tests -p 'test_*.py'
find Build/webidl-review -name '*.rs' -print0 | xargs -0 rustfmt --edition 2024 --check
```
