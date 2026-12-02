# Standalone build of the FiLume core (the Rust app compiles the same sources
# through cxx-build; this file is for working on and testing the core alone).
cmake_minimum_required(VERSION 3.20)
project(filume_core LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

add_library(filume_core STATIC src/detect.cpp src/engine.cpp)
target_include_directories(filume_core PUBLIC include)
if(MSVC)
  target_compile_options(filume_core PRIVATE /W4 /utf-8)
else()
  target_compile_options(filume_core PRIVATE -Wall -Wextra -Wpedantic)
endif()

enable_testing()
add_executable(filume_core_tests tests/core_tests.cpp)
target_link_libraries(filume_core_tests PRIVATE filume_core)
add_test(NAME filume_core_tests COMMAND filume_core_tests)
