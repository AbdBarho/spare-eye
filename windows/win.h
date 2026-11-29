// Shared between the Windows files.
#pragma once

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <winsock2.h>
#include <windows.h>

#include <filesystem>
#include <string>

#include "core.h"

namespace spareeye {

extern std::filesystem::path exePath;

std::wstring widen(const std::string& s);
std::string narrow(const std::wstring& w);

DWORD waitExit(HANDLE process);  // its exit code; closes the handle
bool regSetString(HKEY root, const std::wstring& key, const wchar_t* value, const std::wstring& data);

// The elevated "--apply-names" run. Returns 0 on success; bit 1 = webcam failed, bit 2 = mic failed.
int applyNamesElevated(const std::string& phoneName);

// webcam.cpp: the webcam's name in its DirectShow registration
std::wstring readWebcamName();
bool writeWebcamName(const std::wstring& name);

// mic.cpp: the mic endpoint's own name, the part before " (VB-Audio Virtual Cable)"; COM must be initialised
std::wstring readMicName();
bool writeMicName(const std::wstring& name);

}  // namespace spareeye
