// Shared between the core's own files only.
#pragma once

#include "core.h"

namespace spareeye {

extern std::string adbPath, ffmpegPath;

std::string describe(const PhoneSettings& s);  // the settings worth logging
void saveShape(const PhoneSettings& s);        // the webcam's shape, for when the phone is not connected

// How long to wait after `failures` failed attempts in a row: 1, 2, 4 ... 30 s.
int backoffMs(int failures);

void controlWorker();
void videoWorker();
void audioWorker();

}  // namespace spareeye
