import_js_runtime_program_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME test_wasm)
ladybird_utility(test-wasm SOURCES test-wasm.cpp LIBS test_wasm_libraries LibMain)
set(wasm_test_root "${LADYBIRD_SOURCE_DIR}")
if (INCLUDE_WASM_SPEC_TESTS)
    set(wasm_test_root "${CMAKE_BINARY_DIR}")
endif()
add_test(
    NAME Wasm
    COMMAND test-wasm --show-progress=false "${wasm_test_root}/Libraries/LibWasm/Tests"
)

add_test(
    NAME wasm-export-noop-concrete-types
    COMMAND wasm --export-noop --instantiate "${CMAKE_CURRENT_SOURCE_DIR}/Fixtures/export-noop-concrete-types.wasm"
)
set_tests_properties(wasm-export-noop-concrete-types PROPERTIES PASS_REGULAR_EXPRESSION "Cannot stub import global of a type that names a type of its module\nMissing import 'env::global'\nCannot stub import table of a type that names a type of its module\nMissing import 'env::table'\n")

add_test(
    NAME wasm-export-noop
    COMMAND wasm --export-noop --execute run "${CMAKE_CURRENT_SOURCE_DIR}/Fixtures/export-noop-results.wasm"
)
set_tests_properties(wasm-export-noop PROPERTIES PASS_REGULAR_EXPRESSION "Returned:\n  -> 0\n  -> 0\n  -> 0\n  -> addr\\(null\\)\n")

add_test(
    NAME wasm-export-noop-non-defaultable
    COMMAND wasm --export-noop --instantiate "${CMAKE_CURRENT_SOURCE_DIR}/Fixtures/export-noop-non-defaultable.wasm"
)
set_tests_properties(wasm-export-noop-non-defaultable PROPERTIES PASS_REGULAR_EXPRESSION "Cannot stub import function of a type that has no default value\nMissing import 'env::function'\nCannot stub import global of a type that has no default value\nMissing import 'env::global'\nCannot stub import table of a type that has no default value\nMissing import 'env::table'\n")

add_test(
    NAME wasm-export-js-throws-symbol
    COMMAND wasm --export-js "env.f()=(() => { throw Symbol(); })()" --execute run "${CMAKE_CURRENT_SOURCE_DIR}/Fixtures/call-import.wasm"
)
set_tests_properties(wasm-export-js-throws-symbol PROPERTIES PASS_REGULAR_EXPRESSION "JS exception: Symbol\\(\\)\nExecution trapped: JS exception\n")

# The default name of a linked module is the title of its file, in the platform's own path syntax.
file(TO_NATIVE_PATH "${CMAKE_CURRENT_SOURCE_DIR}/Fixtures/link-provider.wasm" link_provider_path)
add_test(
    NAME wasm-link-default-name
    COMMAND wasm --link "${link_provider_path}" --execute run "${CMAKE_CURRENT_SOURCE_DIR}/Fixtures/link-consumer.wasm"
)
set_tests_properties(wasm-link-default-name PROPERTIES PASS_REGULAR_EXPRESSION "Returned:\n  -> 42\n")
