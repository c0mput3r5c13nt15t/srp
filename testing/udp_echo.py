# UDP echo application for the end-to-end tests: answers every datagram
# with the same bytes. Usage: python3 udp_echo.py BIND_ADDR PORT
import socket
import sys

sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
sock.bind((sys.argv[1], int(sys.argv[2])))
while True:
    data, peer = sock.recvfrom(65535)
    sock.sendto(data, peer)
