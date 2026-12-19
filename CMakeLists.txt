cmake_minimum_required(VERSION 3.24)
if(POLICY CMP0141)
    cmake_policy(SET CMP0141 NEW)
endif()

project(MiaoPic VERSION 3.0.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

option(MIAOPIC_BUILD_TESTS "Build MiaoPic Qt C++ unit tests" ON)
option(MIAOPIC_SKIP_CARGO_BUILD "Skip invoking cargo build for miaopic-ffi" OFF)
option(MIAOPIC_DEPLOY_QT "Run windeployqt on MiaoPic.exe after build (Windows)" OFF)

# 允许在未配置 QT_ROOT 时回退到本机标准 Qt 6.8.3 路径
if(EXISTS "C:/Qt/6.8.3/msvc2022_64")
    list(APPEND CMAKE_PREFIX_PATH "C:/Qt/6.8.3/msvc2022_64")
endif()

# ---- Rust FFI (miaopic-ffi cdylib) 编排 ----
find_program(CARGO_EXECUTABLE cargo REQUIRED)

if(CMAKE_BUILD_TYPE STREQUAL "Release" OR CMAKE_BUILD_TYPE STREQUAL "RelWithDebInfo")
    set(MIAOPIC_RUST_PROFILE_DIR "release")
    set(MIAOPIC_CARGO_PROFILE_ARGS "--release")
else()
    set(MIAOPIC_RUST_PROFILE_DIR "debug")
    set(MIAOPIC_CARGO_PROFILE_ARGS "")
endif()

set(MIAOPIC_FFI_INCLUDE_DIR "${CMAKE_CURRENT_SOURCE_DIR}/crates/miaopic-ffi/include")
set(MIAOPIC_FFI_HEADER "${MIAOPIC_FFI_INCLUDE_DIR}/miaopic_ffi.h")
set(MIAOPIC_RUST_TARGET_DIR "${CMAKE_CURRENT_SOURCE_DIR}/target/${MIAOPIC_RUST_PROFILE_DIR}")

if(WIN32)
    set(MIAOPIC_FFI_DLL "${MIAOPIC_RUST_TARGET_DIR}/miaopic_ffi.dll")
    set(MIAOPIC_FFI_IMPLIB "${MIAOPIC_RUST_TARGET_DIR}/miaopic_ffi.dll.lib")
    set(MIAOPIC_PLUGIN_SIDECAR "${MIAOPIC_RUST_TARGET_DIR}/miaopic-plugin-sidecar.exe")
    set(MIAOPIC_MCP_BRIDGE "${MIAOPIC_RUST_TARGET_DIR}/miaopic-mcp.exe")
    set(MIAOPIC_AI_WORKER "${MIAOPIC_RUST_TARGET_DIR}/miaopic-ai-worker.exe")
else()
    set(MIAOPIC_FFI_DLL "${MIAOPIC_RUST_TARGET_DIR}/libmiaopic_ffi${CMAKE_SHARED_LIBRARY_SUFFIX}")
    set(MIAOPIC_FFI_IMPLIB "${MIAOPIC_FFI_DLL}")
    set(MIAOPIC_PLUGIN_SIDECAR "${MIAOPIC_RUST_TARGET_DIR}/miaopic-plugin-sidecar")
    set(MIAOPIC_MCP_BRIDGE "${MIAOPIC_RUST_TARGET_DIR}/miaopic-mcp")
    set(MIAOPIC_AI_WORKER "${MIAOPIC_RUST_TARGET_DIR}/miaopic-ai-worker")
endif()

file(MAKE_DIRECTORY "${MIAOPIC_FFI_INCLUDE_DIR}")

set(MIAOPIC_CARGO_EXTRA_ARGS "")
get_filename_component(_repo_root "${CMAKE_CURRENT_SOURCE_DIR}/.." ABSOLUTE)
set(_local_cargo_vendor "${_repo_root}/.cargo-vendor")
if(EXISTS "${_local_cargo_vendor}" AND NOT DEFINED ENV{MIAOPIC_NO_VENDOR})
    list(APPEND MIAOPIC_CARGO_EXTRA_ARGS
        --config "source.crates-io.replace-with='vendored-sources'"
        --config "source.vendored-sources.directory='${_local_cargo_vendor}'"
    )
endif()

if(NOT MIAOPIC_SKIP_CARGO_BUILD)
    add_custom_target(miaopic_ffi_build ALL
        COMMAND "${CARGO_EXECUTABLE}" build -p miaopic-ffi -p miaopic-plugin-sidecar -p miaopic-mcp -p miaopic-ai-worker ${MIAOPIC_CARGO_PROFILE_ARGS} ${MIAOPIC_CARGO_EXTRA_ARGS}
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
        BYPRODUCTS "${MIAOPIC_FFI_DLL}" "${MIAOPIC_FFI_IMPLIB}" "${MIAOPIC_FFI_HEADER}" "${MIAOPIC_PLUGIN_SIDECAR}" "${MIAOPIC_MCP_BRIDGE}" "${MIAOPIC_AI_WORKER}"
        COMMENT "Building Rust FFI library, plugin sidecar, MCP bridge & local AI worker (${MIAOPIC_RUST_PROFILE_DIR})"
        USES_TERMINAL
    )
else()
    add_custom_target(miaopic_ffi_build)
endif()

add_library(miaopic_ffi SHARED IMPORTED GLOBAL)
set_target_properties(miaopic_ffi PROPERTIES
    IMPORTED_LOCATION "${MIAOPIC_FFI_DLL}"
    IMPORTED_IMPLIB "${MIAOPIC_FFI_IMPLIB}"
    INTERFACE_INCLUDE_DIRECTORIES "${MIAOPIC_FFI_INCLUDE_DIR}"
)
add_dependencies(miaopic_ffi miaopic_ffi_build)

if(MIAOPIC_BUILD_TESTS)
    enable_testing()
endif()

add_subdirectory(apps/desktop-qt)
