"""Exercise concurrent flows to one listener, one stream reset, and ordinary UDP."""
import concurrent.futures
import os
import socket
import struct
import sys
import time
from pathlib import Path

mode, address = sys.argv[1:]
family = socket.AF_INET6 if ":" in address else socket.AF_INET
target = (address, 9011)
count = 8
idle = int(os.environ.get("VM_TEST_IDLE_SECS", 0))


def respond(conn):
    with conn:
        conn.settimeout(idle + 10)
        if conn.recv(1) == b"R":
            conn.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
            return
        conn.sendall(b"E")
        while data := conn.recv(32768):
            conn.sendall(data)


def exchange(index):
    with socket.create_connection(target, timeout=idle + 12) as conn:
        if index == 0:
            conn.sendall(b"R")
            try:
                conn.recv(1)
            except ConnectionResetError:
                return
            raise AssertionError("remote reset did not reach the client")
        payload = os.urandom(index * 16384)
        conn.sendall(b"E")
        assert conn.recv(1) == b"E"
        if index == 1 and idle:
            def handshakes():
                return Path("a.log").read_text().count("QUIC session established")
            before = handshakes()
            time.sleep(idle)
            assert handshakes() == before, "idle socket caused a new QUIC handshake"
        conn.sendall(payload)
        conn.shutdown(socket.SHUT_WR)
        with conn.makefile("rb") as reader:
            assert reader.read() == payload


with concurrent.futures.ThreadPoolExecutor(count) as workers, socket.socket(family, socket.SOCK_DGRAM) as udp:
    udp.settimeout(15)
    if mode == "server":
        with socket.create_server(target, family=family) as listener:
            listener.settimeout(15)
            udp.bind(target)
            Path("echo-ready").touch()
            data, peer = udp.recvfrom(4096)
            udp.sendto(data, peer)
            futures = [workers.submit(respond, listener.accept()[0]) for _ in range(count)]
            for future in futures:
                future.result()
    else:
        udp.sendto(b"UDP echo", target)
        assert udp.recvfrom(4096)[0] == b"UDP echo"
        list(workers.map(exchange, range(count)))
