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
