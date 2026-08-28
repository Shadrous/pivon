cmake_minimum_required(VERSION 3.14)
project(runner LANGUAGES CXX)

# Define the application target. To change its name, change BINARY_NAME in the
# top-level CMakeLists.txt, not the value here, or `flutter run` will no longer
# work.
#
# Any new source files that you add to the application should be added here.
add_executable(${BINARY_NAME} WIN32
  "flutter_window.cpp"
  "main.cpp"
  "utils.cpp"
  "win32_window.cpp"
  "${FLUTTER_MANAGED_DIR}/generated_plugin_registrant.cc"
  "Runner.rc"
  "runner.exe.manifest"
)

# Apply the standard set of build settings. This can be removed for applications
# that need different build settings.
apply_standard_settings(${BINARY_NAME})

# Add preprocessor definitions for the build version.
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION=\"${FLUTTER_VERSION}\"")
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION_MAJOR=${FLUTTER_VERSION_MAJOR}")
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION_MINOR=${FLUTTER_VERSION_MINOR}")
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION_PATCH=${FLUTTER_VERSION_PATCH}")
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION_BUILD=${FLUTTER_VERSION_BUILD}")

# Disable Windows macros that collide with C++ standard library functions.
target_compile_definitions(${BINARY_NAME} PRIVATE "NOMINMAX")

# Add dependency libraries and include directories. Add any application-specific
# dependencies here.
target_link_libraries(${BINARY_NAME} PRIVATE flutter flutter_wrapper_app)
target_link_libraries(${BINARY_NAME} PRIVATE "dwmapi.lib")
target_include_directories(${BINARY_NAME} PRIVATE "${CMAKE_SOURCE_DIR}")

# Run the Flutter tool portions of the build. This must not be removed.
add_dependencies(${BINARY_NAME} flutter_assemble)

# Build and place the Rust API beside the Flutter executable. The generated
# FRB loader intentionally opens this DLL from the executable directory, so
# debug and release builds cannot accidentally run with a stale/missing API.
set(PIERTANOVA_PROJECT_ROOT "${CMAKE_CURRENT_SOURCE_DIR}/../../..")
set(PIERTANOVA_RUST_MANIFEST "${PIERTANOVA_PROJECT_ROOT}/rust/Cargo.toml")
set(PIERTANOVA_RUST_DLL_DEBUG
    "${PIERTANOVA_PROJECT_ROOT}/rust/target/debug/piertanova_api.dll")
set(PIERTANOVA_RUST_DLL_RELEASE
    "${PIERTANOVA_PROJECT_ROOT}/rust/target/release/piertanova_api.dll")
add_custom_command(TARGET ${BINARY_NAME} POST_BUILD
  COMMAND cargo build --manifest-path "${PIERTANOVA_RUST_MANIFEST}"
    -p piertanova-api $<$<CONFIG:Release>:--release>
  COMMAND ${CMAKE_COMMAND} -E copy_if_different
    "$<IF:$<CONFIG:Release>,${PIERTANOVA_RUST_DLL_RELEASE},${PIERTANOVA_RUST_DLL_DEBUG}>"
    "$<TARGET_FILE_DIR:${BINARY_NAME}>/piertanova_api.dll"
  COMMENT "Building and bundling the Rust Flutter bridge library"
  VERBATIM)
