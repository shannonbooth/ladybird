# Rust Web IDL generator

This host tool generates Rust binding modules for LibWeb. The normal build still
uses Python for every interface. Run these commands from the Ladybird root.

## Generate and check everything

```sh
cargo build --locked -p webidl
target/debug/webidl generate --format --output-dir Build/webidl-review --all
python3 -B Meta/WebIDL/check_bindings.py --full Build/webidl-review --check-native-types
python3 -B Meta/WebIDL/compare_properties.py Build/webidl-review
```

At Ladybird `193400a067a`, the generator reads 785 IDL inputs and emits all
512 Rust interfaces and both Rust namespaces. The [output writer](src/output.rs)
creates three groups in one run.

| Directory | Contents |
| --- | --- |
| `modules/` | One file per Rust interface or namespace, plus a manifest of source locations and globally assigned IDs |
| `shared/` | Conversions, external IDs, wrapper bridges, reflection, event handlers, serialization dispatch, interface objects and wrapper classes |
| `native/` | Declaration previews grouped by the Rust module that owns the corresponding handwritten types |

The top-level manifest records inputs, module order, shared sections and paths
for 714 native types. `--format` runs rustfmt with the repository settings in a
temporary directory before publishing. Omit it for direct template output.

`--full` checks the selection against the Python inventory, requires all nine
shared sections and builds the `libweb_bindings_rust` static library and rlib.
Omit the directory to generate fresh files in a temporary directory.
The checker sets `LIBWEB_RUST_BINDINGS` only for this Cargo process and keeps
its target directory under `Build/webidl-check`. Python assembles the crate
and supplies C++ interface contributions to the mixed tables. The Rust host
tool computes the shared conversion directions independently.

`--check-native-types` compiles the declarations used by the Rust bindings
alongside the handwritten types. At this revision that checks 326 dictionaries,
157 enums, 98 unions, 27 polymorphic families and 46 callback aliases. The
checks compare fields, variant payloads and conversion signatures. They use
the public conversions of the opaque `AnyEvent` handle. Production storage,
custom tracing, event classes and API implementations remain handwritten.

## Inspect a binding

```sh
cargo build --locked -p webidl
target/debug/webidl check
target/debug/webidl generate --output-dir Build/webidl-modules TextEncoder TextDecoder
python3 -B Meta/WebIDL/check_bindings.py Build/webidl-modules
```

Read `Build/webidl-modules/TextEncoder.rs` alongside
[TextEncoder.idl](../../Libraries/LibWeb/Encoding/TextEncoder.idl). The module
includes the getter from `TextEncoderCommon`. Selecting it leaves
`TextEncoderStream` with Python. Each entry in `manifest.json` records the
IDL source, generated file and interface ID from the full graph.

Use a separate output directory for each selection. The generator plans the
whole request before writing, rejects unexpected files and leaves unchanged
files alone. Unsupported modules fail with a diagnostic. Generated code is
for review and isolated builds only.

### Isolate a failure

The following options use `cargo check` for smaller comparisons.

* Supply a module directory to replace just those modules in both Python
  validation and emission. Add `--shared` to replace the shared sections too.
* Use `--conversions` to isolate dictionary and enum conversions using Python's
  requested directions. This is separate from the complete `--shared` check.
* Use `--available` to check the subset accepted by `webidl coverage` if a new
  IDL feature blocks a full build. The coverage report lists the first
  planning error at its IDL location. Use `--full` to require every module.

### Compare with Python

```sh
target/debug/webidl coverage > Build/webidl-coverage.json
target/debug/webidl usage > Build/webidl-usage.json
target/debug/webidl types > Build/webidl-types.json
python3 -B Meta/WebIDL/baseline.py --inventory-only > Build/python-inventory.json
target/debug/webidl inventory > Build/rust-inventory.json
cmp Build/python-inventory.json Build/rust-inventory.json
python3 -B Meta/WebIDL/baseline.py > Build/python-bindings.json
```

The inventory comparison checks input order, resolved declarations, provenance
and interface numbering. The full baseline adds Python binding decisions for
review. The [property comparison](compare_properties.py) checks installation
order, names, lengths, exposure guards, receivers, direct getter layouts and
native dispatch targets. It cannot establish runtime behavior or equivalence
of every branch predicate.

## How a native call is chosen

1. [Read the ordered inputs](src/input.rs), including generated CSS factories.
   [Resolve](src/resolve.rs) aliases, inheritance, partials and mixins across the
   full graph. C++ declarations participate in type lookup and numbering.
   Only Rust implementations are eligible for module generation.
2. [Map IDL types](src/types.rs) by use site. A dictionary field can need
   different storage from a parameter or a return value. The mapper uses
   resolved IDL and explicit policies. It never parses the handwritten Rust
   implementation to guess the contract. Compiling against LibWeb tests it.
3. [Plan the module](src/bindings.rs), including receiver, realm, exposed
   properties, argument conversions and overload dispatch. [Emit](src/emit.rs)
   Rust using the [template macro](Template/src/lib.rs). Keep control flow in
   Rust and use typed fragments for names, paths, expressions and blocks.
   The printer handles indentation and argument wrapping.
4. Use `target/debug/webidl declaration TextEncoderEncodeIntoResult` to preview
   a native declaration. Inspect the compile-only checks with
   `target/debug/webidl assert-native-types`. The output is derived from IDL,
   including the special storage for output-only rooted collections.

### Return representations

The initial audit identified 45 results. The 33 base-interface results need
polymorphic Rust types derived from inheritance. The remaining 12 getters
have [checked policies](src/types/results.rs) for existing native signatures.
For each policy, test the producer, change the implementation separately, then
remove the entry when the ordinary mapping compiles and preserves JS behavior.

* For the seven USVString results, test lone surrogates at every input path
  before changing stored UTF-16 values.
* For the two animation results, establish the concrete animation type at
  construction and preserve object identity.
* For the three node results, keep the traced handle and verify its class
  and nullability before narrowing the return type.

## Check the specification comments

Use a local copy of the **rendered** [Web IDL specification](https://webidl.spec.whatwg.org/).
Match the HTML revision to the checkout of `webidl` used for review. The
initial audit used [fac975b](https://github.com/whatwg/webidl/commit/fac975b6f6c86c94723696d68ab12e367d42091b).
The commands below work offline once the HTML and Cargo dependencies are present.

```sh
python3 -B Meta/WebIDL/audit_steps.py Build/webidl/index.html dfn-create-operation-function
python3 -B Meta/WebIDL/check_bindings.py --full --check-native-types --spec Build/webidl/index.html
```

Use a bare spec link on the implementing function. Copy the numbered steps
verbatim in order, preserving punctuation, nested numbering and notes.
Mark unimplemented steps with `// FIXME: N. …`. Keep the complete algorithm
in the deciding function and retain the original numbers in specialized
output. Review the rendered code alongside the spec.

`--spec` checks the [listed algorithms](audit_steps.py) and linked module
specializations, including repeated calls in overload arms. It normalizes
whitespace. Review unnumbered prose, tables, which branches were emitted and
the actual behavior separately. Add new algorithms to the audit as they land.

## Tests

```sh
cargo test --locked -p webidl -p webidl_template
cargo clippy --locked -p webidl -p webidl_template --all-targets -- -D warnings
cargo fmt --check -p webidl -p webidl_template
python3 -B -m unittest discover -s Meta/WebIDL/tests -p 'test_*.py'
find Build/webidl-review -name '*.rs' -print0 | xargs -0 rustfmt --edition 2024 --check
```

## Behavior to verify before a production switch

All modules in the current corpus generate successfully. Existing `[FIXME]`
members still install their placeholder properties. The compiler rejects
unsupported future forms. Unused spec branches in the templates retain
numbered FIXME comments.

Keep observable changes separate from the port. The comparison build
preserves the following legacy behavior.

* Constructors read `newTarget.prototype` before argument conversion. Enum
  setters also ignore exceptions thrown by the string conversion.
* Overload selection has special cases for dictionary unions and callable
  objects. An enum in a numeric union is tested against exact string keywords
  before numeric fallback.
* The async iterator security check uses the identifier `entries`.
  Exposure to `Worker` includes audio worklets.

The isolated generator already propagates a throwing iterator lookup and
reuses the iterator method. The [iterator fixture](tests/fixtures/overload_iterator.rs.in)
covers that change. The two [URLPattern constructor overloads](https://urlpattern.spec.whatwg.org/#urlpattern)
disagree on optionality before their distinguishing argument. The validator
reports that independently of dispatch compatibility.

Before switching an interface, exercise the CMake dependencies, a linked
browser, Web Platform Tests, incremental rebuilds, rollback and performance.
Transfer ownership of shared definitions separately. Keep the production
selection empty during these checks.
