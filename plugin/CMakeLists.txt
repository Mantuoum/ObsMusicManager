cmake_minimum_required(VERSION 3.20)
project(obs-music-manager-plugin LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")

# Host targets (plugin-tone and the pure C++ host tests) need no OBS SDK.
# Pass -DOMM_BUILD_OBS_PLUGIN=OFF to skip the OBS plugin DLL on machines/CI
# without OBS headers and an obs.dll-derived import library.
option(OMM_BUILD_OBS_PLUGIN "Build the OBS Studio plugin DLL" ON)
set(OBS_INCLUDE_DIR "" CACHE PATH "Path to the OBS Studio libobs headers (e.g. obs-studio/libobs)")
set(OBS_IMPORT_LIB "" CACHE FILEPATH "Import library for the installed obs.dll")

add_executable(plugin-tone tools/tone_client.cpp)
target_include_directories(plugin-tone PRIVATE src)
target_compile_definitions(plugin-tone PRIVATE NOMINMAX WIN32_LEAN_AND_MEAN UNICODE _UNICODE)
target_link_libraries(plugin-tone PRIVATE winmm)
set_target_properties(plugin-tone PROPERTIES
  OUTPUT_NAME "plugin-tone"
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")

add_executable(plugin-tests tests/plugin_tests.cpp)
target_include_directories(plugin-tests PRIVATE src)
set_target_properties(plugin-tests PROPERTIES
  OUTPUT_NAME "plugin-tests"
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")
enable_testing()
add_test(NAME plugin_tests COMMAND plugin-tests)

# Windows named-pipe integration test: launches plugin-tone.exe against a mock
# plugin client on a private pipe name (no OBS required).
add_executable(plugin-pipe-tests tests/pipe_integration_tests.cpp)
target_include_directories(plugin-pipe-tests PRIVATE src)
target_link_libraries(plugin-pipe-tests PRIVATE winmm)
set_target_properties(plugin-pipe-tests PROPERTIES
  OUTPUT_NAME "plugin-pipe-tests"
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")
add_test(NAME plugin_pipe_tests COMMAND plugin-pipe-tests $<TARGET_FILE:plugin-tone>)

if(OMM_BUILD_OBS_PLUGIN)
  if(NOT OBS_INCLUDE_DIR OR NOT EXISTS "${OBS_INCLUDE_DIR}/obs-module.h")
    message(FATAL_ERROR "Pass -DOBS_INCLUDE_DIR=<path to obs-studio/libobs> (or -DOMM_BUILD_OBS_PLUGIN=OFF for host tests only)")
  endif()
  if(NOT OBS_IMPORT_LIB OR NOT EXISTS "${OBS_IMPORT_LIB}")
    message(FATAL_ERROR "Pass -DOBS_IMPORT_LIB=<path to obs.lib generated from obs.dll> (or -DOMM_BUILD_OBS_PLUGIN=OFF for host tests only)")
  endif()

  if(NOT EXISTS "${OBS_INCLUDE_DIR}/obsconfig.h")
    file(WRITE "${CMAKE_BINARY_DIR}/generated/obsconfig.h"
      "#pragma once\n#define OBS_RELEASE_CANDIDATE 0\n#define OBS_BETA 0\n")
  endif()

  add_library(obs-music-manager MODULE src/plugin.cpp)
  target_include_directories(obs-music-manager PRIVATE
    "${OBS_INCLUDE_DIR}"
    "${CMAKE_BINARY_DIR}/generated")
  target_compile_definitions(obs-music-manager PRIVATE NOMINMAX WIN32_LEAN_AND_MEAN UNICODE _UNICODE)
  target_link_libraries(obs-music-manager PRIVATE "${OBS_IMPORT_LIB}" winmm)
  set_target_properties(obs-music-manager PROPERTIES
    PREFIX ""
    OUTPUT_NAME "obs-music-manager"
    SUFFIX ".dll"
    PDB_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin"
    RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin"
    LIBRARY_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")

  # Put the plugin in the OBS 33+ layout as a convenience target.
  add_custom_target(plugin-layout ALL
    COMMAND ${CMAKE_COMMAND} -E make_directory "${CMAKE_BINARY_DIR}/layout/obs-music-manager/data/locale"
    COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "$<TARGET_FILE:obs-music-manager>" "${CMAKE_BINARY_DIR}/layout/obs-music-manager/obs-music-manager.dll"
    DEPENDS obs-music-manager)
endif()
