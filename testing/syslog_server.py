# Minimal syslog server for tests: prints every message it receives over UDP
# (RFC 5426) or TCP (RFC 6587, octet counting).
# Usage: python3 syslog_server.py BIND_ADDR PORT
import socketserver
import sys
import threading


def show(message):
    print(message.decode(), flush=True)


class Udp(socketserver.BaseRequestHandler):
    def handle(self):
        show(self.request[0])


class Tcp(socketserver.StreamRequestHandler):
    def handle(self):
        length = b""
        while byte := self.rfile.read(1):
            if byte == b" ":
                show(self.rfile.read(int(length)))
                length = b""
            else:
                length += byte


addr = (sys.argv[1], int(sys.argv[2]))
tcp = socketserver.ThreadingTCPServer(addr, Tcp)
threading.Thread(target=tcp.serve_forever, daemon=True).start()
socketserver.UDPServer(addr, Udp).serve_forever()
