cmake_minimum_required(VERSION 3.13)

# Import the Raspberry Pi Pico SDK. Set PICO_SDK_PATH in your environment or pass
# -DPICO_SDK_PATH=/path/to/pico-sdk on the cmake command line.
if(NOT DEFINED ENV{PICO_SDK_PATH} AND NOT DEFINED PICO_SDK_PATH)
    message(FATAL_ERROR "PICO_SDK_PATH is not set. Point it to a local checkout of https://github.com/raspberrypi/pico-sdk")
endif()

if(DEFINED ENV{PICO_SDK_PATH} AND NOT DEFINED PICO_SDK_PATH)
    set(PICO_SDK_PATH $ENV{PICO_SDK_PATH})
endif()

include(${PICO_SDK_PATH}/external/pico_sdk_import.cmake)

project(edgewise_hil_siggen C CXX ASM)
set(CMAKE_C_STANDARD 11)
set(CMAKE_CXX_STANDARD 17)

pico_sdk_init()

add_executable(edgewise_hil_siggen
    src/main.c
)

target_include_directories(edgewise_hil_siggen PRIVATE
    ${CMAKE_CURRENT_LIST_DIR}/src
)

target_link_libraries(edgewise_hil_siggen
    pico_stdlib
    hardware_clocks
    hardware_gpio
    hardware_pwm
    hardware_uart
)

pico_enable_stdio_usb(edgewise_hil_siggen 0)
pico_enable_stdio_uart(edgewise_hil_siggen 0)

pico_add_extra_outputs(edgewise_hil_siggen)
