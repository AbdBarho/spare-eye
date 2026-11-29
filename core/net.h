// TCP to the phone, through the ports adb forwards to 127.0.0.1. Portable (Winsock or POSIX).
#pragma once

#include <cstddef>
#include <cstdint>
#include <string>

namespace spareeye {

using Socket = std::intptr_t;  // a SOCKET on Windows, a file descriptor elsewhere
constexpr Socket NO_SOCKET = -1;

void netInit();  // once, before any other call

// Connects to 127.0.0.1:`port` with TCP_NODELAY; NO_SOCKET if nothing answers.
Socket connectPhone(int port);

// Like recv: the number of bytes read, 0 when the phone closed the connection, < 0 on error.
int recvSome(Socket s, char* buf, int size);

bool sendAll(Socket s, const char* data, size_t size);

// Reads one '\n'-terminated line; whatever follows it stays in `buf`.
bool recvLine(Socket s, std::string& buf, std::string& line);

// Ends the connection both ways, waking a thread blocked in recvSome. The socket stays open.
void shutdownSocket(Socket s);
void closeSocket(Socket s);

}  // namespace spareeye
