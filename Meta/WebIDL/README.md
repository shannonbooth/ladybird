# Rust Web IDL generator

This host tool generates Rust binding modules for LibWeb. The normal build still
uses Python for every interface. Run these commands from the Ladybird root.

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

## Check the whole corpus

```sh
mkdir -p Build
target/debug/webidl coverage > Build/webidl-coverage.json
target/debug/webidl types > Build/webidl-types.json
python3 -B Meta/WebIDL/check_bindings.py --available --conversions
```

* `coverage` reports the first reason the generator cannot emit each remaining
  Rust interface or namespace. A successful entry means the planner accepted
  the module. Use the combined check to verify compilation.
* `--available` generates all accepted modules in a temporary directory, checks
  the manifest against the coverage report and Python's IDs, and substitutes
  those modules in both Python validation and emission.
* `--conversions` asks Python's `DefinitionUsage` for the required directions
  across **all** consumers, then substitutes Rust-generated dictionary and enum
  conversions. It can also be used alone or with a module directory.
* The check sets `LIBWEB_RUST_BINDINGS` for one `cargo check` of
  `libweb_bindings_rust` with a separate target directory under `Build`.
  Python still supplies the rest of the crate, including shared registries.
  No CMake output or production selection changes.

### Compare with Python

```sh
python3 -B Meta/WebIDL/baseline.py --inventory-only > Build/python-inventory.json
target/debug/webidl inventory > Build/rust-inventory.json
cmp Build/python-inventory.json Build/rust-inventory.json
python3 -B Meta/WebIDL/baseline.py > Build/python-bindings.json
```

The inventory comparison checks input order, resolved declarations, provenance
and interface numbering. The full baseline adds Python binding decisions for
review. Matching inventories alone cannot establish JS behavior.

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
   a native declaration. Existing declarations remain authoritative in the
   mixed check. Output-only rooted collections still need representation tests
   before replacing those declarations.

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
python3 -B Meta/WebIDL/check_bindings.py --available --conversions --spec Build/webidl/index.html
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
rustfmt --edition 2024 --check Build/webidl-modules/*.rs
```

## Remaining work before a production switch

At Ladybird `193400a067a`, the combined check covers 343 interfaces, two
namespaces and 483 shared dictionary and enum definitions. Of the 169 excluded
modules, the first blocker is event wrapper layout for 63, unsupported member
forms for 54 and default serialization for 16. Regenerate the coverage report
for individual locations and the other blockers.

1. Complete binding support for event wrapper layouts and direct getters,
   indexed and named properties, stringifiers, iterators and collections,
   default serialization, rooted variadics, reflection, cached accessors and
   the remaining realm and branding cases. Event implementation classes stay
   handwritten. Finish layout checks and review rustfmt differences on the
   wider set of generated modules.
2. Finish independent shared usage analysis, unions, callbacks, polymorphic
   declarations, tracing, serialization and registration. Verify per-definition
   ownership with consumers from both generators.
3. Test observable differences separately. Legacy code looks up
   `newTarget.prototype` before argument conversion, suppresses exceptions
   during enum assignment and has special dictionary and callable overload
   rules. The isolated generator already propagates a throwing iterator lookup
   and reuses the iterator method. Verify that change against Web Platform
   Tests. The two [URLPattern constructor overloads](https://urlpattern.spec.whatwg.org/#urlpattern)
   disagree on optionality before their distinguishing argument. Keep that
   validation finding separate from dispatch compatibility.
4. Exercise a linked LibWeb build, browser tests, incremental rebuilds, rollback
   and performance before enabling the first interface. Keep the production
   selection empty until the full generator and mixed build are ready.
