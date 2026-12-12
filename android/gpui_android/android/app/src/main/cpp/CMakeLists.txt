# Nothing to compile here: cargo-ndk produces libgpui_android.so directly into jniLibs.
# This file exists only so AGP has a native build to hang the ABI filters on.
cmake_minimum_required(VERSION 3.22.1)
project(gpui_android_stub)

add_library(gpui_android_stub SHARED stub.c)
