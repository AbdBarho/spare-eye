#include "net.h"

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <winsock2.h>
#include <ws2tcpip.h>
#pragma comment(lib, "ws2_32.lib")
#else
#include <arpa/inet.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <sys/socket.h>
#include <unistd.h>
#endif

namespace spareeye {

#ifdef _WIN32
using Native = SOCKET;
constexpr int SEND_FLAGS = 0;
#else
using Native = int;
constexpr int SEND_FLAGS = MSG_NOSIGNAL;  // a closed connection is an error, not SIGPIPE
#endif

void netInit() {
#ifdef _WIN32
    WSADATA wsa;
    WSAStartup(MAKEWORD(2, 2), &wsa);
#endif
}

Socket connectPhone(int port) {
    Native s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if ((Socket)s == NO_SOCKET) return NO_SOCKET;
    sockaddr_in a{};
    a.sin_family = AF_INET;
    a.sin_port = htons((unsigned short)port);
    a.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    int one = 1;
    setsockopt(s, IPPROTO_TCP, TCP_NODELAY, (const char*)&one, sizeof(one));
    if (connect(s, (sockaddr*)&a, sizeof(a)) != 0) {
        closeSocket((Socket)s);
        return NO_SOCKET;
    }
    return (Socket)s;
}

int recvSome(Socket s, char* buf, int size) { return (int)recv((Native)s, buf, size, 0); }

bool sendAll(Socket s, const char* data, size_t size) {
    while (size) {
        int n = (int)send((Native)s, data, (int)size, SEND_FLAGS);
        if (n <= 0) return false;
        data += n;
        size -= n;
    }
    return true;
}

bool recvLine(Socket s, std::string& buf, std::string& line) {
    size_t nl;
    while ((nl = buf.find('\n')) == std::string::npos) {
        char chunk[1024];
        int n = recvSome(s, chunk, sizeof(chunk));
        if (n <= 0) return false;
        buf.append(chunk, n);
    }
    line = buf.substr(0, nl);
    buf.erase(0, nl + 1);
    return true;
}

void shutdownSocket(Socket s) {
#ifdef _WIN32
    shutdown((Native)s, SD_BOTH);
#else
    shutdown((Native)s, SHUT_RDWR);
#endif
}

void closeSocket(Socket s) {
#ifdef _WIN32
    closesocket((Native)s);
#else
    close((Native)s);
#endif
}

}  // namespace spareeye
