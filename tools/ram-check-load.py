#!/usr/bin/env python3
"""Plays two RTSP listeners and one browser for the firmware `ram-check`.

Reports how much audio each one received. 96 KB/s is real time.
"""

import argparse
import base64
import os
import re
import socket
import sys
import threading
import time

EXPECTED = 96.0


def receive(name, sock, end, results):
    start, total = time.time(), 0
    keep_alive = start + 20
    sock.settimeout(5)
    try:
        while time.time() < end:
            if name != "browser" and time.time() > keep_alive:
                sock.sendall(b"OPTIONS * RTSP/1.0\r\nCSeq: 9\r\n\r\n")
                keep_alive += 20
            data = sock.recv(16384)
            if not data:
                print(f"{name}: closed by the device")
                break
            total += len(data)
    except OSError as error:
        print(f"{name}: {error}")
    results[name] = total / 1000 / (time.time() - start)
    sock.close()


def open_rtsp(host, port):
    """Plays /mic0 with the audio on the RTSP connection."""
    sock = socket.create_connection((host, port), 10)
    url = f"rtsp://{host}:{port}/mic0"

    def request(number, method, target, header=""):
        sock.sendall(f"{method} {target} RTSP/1.0\r\nCSeq: {number}\r\n{header}\r\n".encode())
        answer = b""
        while b"\r\n\r\n" not in answer:
            data = sock.recv(1024)
            if not data:
                break
            answer += data
        if b" 200 " not in answer.split(b"\r\n")[0]:
            sys.exit(f"{method} failed: {answer!r}")
        return answer.decode(errors="replace")

    description = request(1, "DESCRIBE", url, "Accept: application/sdp\r\n")
    controls = re.findall(r"a=control:(\S+)", description)
    track = controls[-1] if controls else ""
    if not track.startswith("rtsp://"):
        track = f"{url}/{track}"
    transport = "Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n"
    answer = request(2, "SETUP", track, transport)
    session = re.search(r"Session: *([^;\s]+)", answer, re.IGNORECASE)[1]
    request(3, "PLAY", url, f"Session: {session}\r\n")
    return sock


def open_live(host, port):
    sock = socket.create_connection((host, port), 10)
    key = base64.b64encode(os.urandom(16)).decode()
    sock.sendall(
        f"GET /live HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
        f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n".encode()
    )
    answer = b""
    while b"\r\n\r\n" not in answer:
        data = sock.recv(1024)
        if not data:
            break
        answer += data
    if b" 101 " not in answer.split(b"\r\n")[0]:
        sys.exit(f"no WebSocket: {answer!r}")
    return sock


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("address")
    parser.add_argument("--seconds", type=float, default=80)
    parser.add_argument("--rtsp", type=int, default=2, help="number of RTSP listeners")
    parser.add_argument("--browser", type=int, default=1, choices=(0, 1))
    parser.add_argument("--web-port", type=int, default=80)
    parser.add_argument("--rtsp-port", type=int, default=8554)
    args = parser.parse_args()

    end = time.time() + args.seconds
    listeners = {f"rtsp{i}": open_rtsp(args.address, args.rtsp_port) for i in range(args.rtsp)}
    if args.browser:
        listeners["browser"] = open_live(args.address, args.web_port)
    results = {}
    threads = [
        threading.Thread(target=receive, args=(name, sock, end, results))
        for name, sock in listeners.items()
    ]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    for name, rate in sorted(results.items()):
        print(f"{name}: {rate:.1f} KB/s")
    sys.exit(any(rate < EXPECTED * 0.95 for rate in results.values()))


if __name__ == "__main__":
    main()
