cmake_minimum_required(VERSION 3.16)
project(pymz_native VERSION 1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release)
endif()

add_compile_options(-Wall -Wextra)

# Shared library with the stable C ABI consumed by the Rust engine.
add_library(pymz_native SHARED
  src/mzxpack_core.cpp
  src/pymz_ffi.cpp
)
target_include_directories(pymz_native PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/include)
set_target_properties(pymz_native PROPERTIES
  CXX_VISIBILITY_PRESET hidden
  VISIBILITY_INLINES_HIDDEN ON
  VERSION ${PROJECT_VERSION}
  SOVERSION ${PROJECT_VERSION_MAJOR}
)

# CLI tool: byte-stable argv protocol (Python suite + scripts depend on it).
add_executable(mzxpack
  mzxpack.cpp
  src/mzxpack_core.cpp
)
target_include_directories(mzxpack PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/include)

enable_testing()

# Core parity tests: reference container byte-for-byte, SHA-256 vectors,
# tamper detection, ELF fixtures.
add_executable(test_parity
  tests/test_parity.cpp
  src/mzxpack_core.cpp
)
target_include_directories(test_parity PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/include)
add_test(
  NAME parity
  COMMAND test_parity ${CMAKE_CURRENT_SOURCE_DIR}/..
)

# C ABI tests against the shared library (the surface Rust calls).
add_executable(test_ffi tests/test_ffi.cpp)
target_link_libraries(test_ffi PRIVATE pymz_native)
target_include_directories(test_ffi PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/include)
file(MAKE_DIRECTORY ${CMAKE_CURRENT_BINARY_DIR}/tmp)
add_test(
  NAME ffi
  COMMAND test_ffi ${CMAKE_CURRENT_SOURCE_DIR}/.. ${CMAKE_CURRENT_BINARY_DIR}/tmp
)
