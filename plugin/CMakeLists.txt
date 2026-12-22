cmake_minimum_required(VERSION 3.20)
project(obs-music-manager-plugin LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")

set(OBS_INCLUDE_DIR "" CACHE PATH "Path to the OBS Studio libobs headers (e.g. obs-studio/libobs)")
set(OBS_IMPORT_LIB "" CACHE FILEPATH "Import library for the installed obs.dll")
if(NOT OBS_INCLUDE_DIR OR NOT EXISTS "${OBS_INCLUDE_DIR}/obs-module.h")
  message(FATAL_ERROR "Pass -DOBS_INCLUDE_DIR=<path to obs-studio/libobs>")
endif()
if(NOT OBS_IMPORT_LIB OR NOT EXISTS "${OBS_IMPORT_LIB}")
  message(FATAL_ERROR "Pass -DOBS_IMPORT_LIB=<path to obs.lib generated from obs.dll>")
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

add_executable(plugin-tone tools/tone_client.cpp)
target_compile_definitions(plugin-tone PRIVATE NOMINMAX WIN32_LEAN_AND_MEAN UNICODE _UNICODE)
target_link_libraries(plugin-tone PRIVATE winmm)
set_target_properties(plugin-tone PROPERTIES
  OUTPUT_NAME "plugin-tone"
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")

# Put the plugin in the OBS 33+ layout as a convenience target.
add_custom_target(plugin-layout ALL
  COMMAND ${CMAKE_COMMAND} -E make_directory "${CMAKE_BINARY_DIR}/layout/obs-music-manager/data/locale"
  COMMAND ${CMAKE_COMMAND} -E copy_if_different
          "$<TARGET_FILE:obs-music-manager>" "${CMAKE_BINARY_DIR}/layout/obs-music-manager/obs-music-manager.dll"
  DEPENDS obs-music-manager)
