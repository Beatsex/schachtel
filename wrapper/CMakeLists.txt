# VST3 (all OSes) and AUv2 (macOS) builds of schachtel via free-audio/clap-wrapper.
# The wrappers load `schachtel.clap` from the standard CLAP folders at runtime, so install both.
# Driven by scripts/wrap_clap.sh / scripts/wrap_clap.ps1.
cmake_minimum_required(VERSION 3.21)
project(schachtel-wrappers LANGUAGES C CXX VERSION 0.1.0)
# clap-wrapper enables OBJC/OBJCXX only inside its own directory, but its macOS sources (.mm) are added
# to our targets here → "Missing variable CMAKE_OBJCXX_COMPILE_OBJECT" unless the top level enables them.
if (APPLE)
    enable_language(OBJC OBJCXX)
endif()

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
if (MSVC)
    add_compile_options(/std:c++17 /Zc:__cplusplus)
endif()
# Static MSVC runtime for every target. clap-wrapper sets this only inside its own directory, so its
# libraries were /MT while our schachtel_vst3 target stayed /MD → LNK2038/LNK2005 on Windows. Static also
# means the plugin needs no VC++ redistributable on the user's machine.
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")

# clap-wrapper fetches the CLAP SDK (1.2.10, MIT) and the VST3 SDK (3.8.0, MIT) itself.
set(CLAP_WRAPPER_DOWNLOAD_DEPENDENCIES TRUE CACHE BOOL "" FORCE)
include(FetchContent)
FetchContent_Declare(
    clap-wrapper
    GIT_REPOSITORY https://github.com/free-audio/clap-wrapper.git
    GIT_TAG c3a2531a5e66572b4246fc64271e2103d0de37bb
)
FetchContent_MakeAvailable(clap-wrapper)

# The VST3 class ID is derived from the CLAP id (com.github.beatsex.schachtel), which never changes.
add_library(schachtel_vst3 MODULE)
target_add_vst3_wrapper(
    TARGET schachtel_vst3
    OUTPUT_NAME "schachtel"
    BUNDLE_IDENTIFIER "com.github.beatsex.schachtel.vst3"
    BUNDLE_VERSION "${PROJECT_VERSION}"
)

if (APPLE)
    add_library(schachtel_auv2 MODULE)
    target_add_auv2_wrapper(
        TARGET schachtel_auv2
        OUTPUT_NAME "schachtel"
        BUNDLE_IDENTIFIER "com.github.beatsex.schachtel.auv2"
        BUNDLE_VERSION "${PROJECT_VERSION}"
        INSTRUMENT_TYPE "aumu"
        MANUFACTURER_NAME "beatsexuell"
        MANUFACTURER_CODE "Btsx"
        SUBTYPE_CODE "Scht"
    )
endif()
