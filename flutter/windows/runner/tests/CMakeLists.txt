cmake_minimum_required(VERSION 3.14)
project(piertanova_startup_tests LANGUAGES CXX)

add_executable(piertanova_startup_tests
  "instance_coordinator_test.cpp"
  "../instance_coordinator.cpp"
)
target_compile_features(piertanova_startup_tests PRIVATE cxx_std_17)
target_include_directories(piertanova_startup_tests PRIVATE "..")
target_link_libraries(piertanova_startup_tests PRIVATE advapi32.lib shell32.lib user32.lib)
