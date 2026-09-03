if(NOT DEFINED PIERTANOVA_PROJECT_ROOT OR NOT DEFINED PIERTANOVA_BUILD_CONFIG OR
   NOT DEFINED PIERTANOVA_OUTPUT_DLL)
  message(FATAL_ERROR "Rust bridge build arguments are incomplete")
endif()

set(PIERTANOVA_MANIFEST
    "${PIERTANOVA_PROJECT_ROOT}/rust/Cargo.toml")

if(PIERTANOVA_BUILD_CONFIG STREQUAL "Release")
  set(PIERTANOVA_RUST_DLL
      "${PIERTANOVA_PROJECT_ROOT}/rust/target/release/piertanova_api.dll")
  execute_process(
    COMMAND cargo build --manifest-path "${PIERTANOVA_MANIFEST}" --release
            -p piertanova-api
    RESULT_VARIABLE PIERTANOVA_BUILD_RESULT)
else()
  set(PIERTANOVA_RUST_DLL
      "${PIERTANOVA_PROJECT_ROOT}/rust/target/debug/piertanova_api.dll")
  execute_process(
    COMMAND cargo build --manifest-path "${PIERTANOVA_MANIFEST}"
            -p piertanova-api
    RESULT_VARIABLE PIERTANOVA_BUILD_RESULT)
endif()

if(NOT PIERTANOVA_BUILD_RESULT EQUAL 0)
  message(FATAL_ERROR "Rust bridge build failed with exit code ${PIERTANOVA_BUILD_RESULT}")
endif()

if(NOT EXISTS "${PIERTANOVA_RUST_DLL}")
  message(FATAL_ERROR "Rust bridge DLL was not produced: ${PIERTANOVA_RUST_DLL}")
endif()

execute_process(
  COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${PIERTANOVA_RUST_DLL}"
          "${PIERTANOVA_OUTPUT_DLL}"
  RESULT_VARIABLE PIERTANOVA_COPY_RESULT)

if(NOT PIERTANOVA_COPY_RESULT EQUAL 0)
  message(FATAL_ERROR "Rust bridge DLL copy failed with exit code ${PIERTANOVA_COPY_RESULT}")
endif()
