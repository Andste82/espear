#!/usr/bin/env python3
"""Plays the stream of the device with little delay. Needs ffmpeg and pacat.

Players such as VLC and ffplay buffer up to a second and never catch up. This
one drops whatever has piled up. Works on Linux and in WSL 2.
"""

import argparse
import fcntl
import os
import select
import subprocess
import sys
import time

RATE = 48000
BYTES_PER_MS = RATE * 2 // 1000
# If more than LIMIT has piled up, only KEEP of it is played.
LIMIT = 60 * BYTES_PER_MS
KEEP = 20 * BYTES_PER_MS
PIPE_SIZE = 4096
F_SETPIPE_SZ = 1031


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("url", help="address from the command `rtsp status`")
    url = parser.parse_args().url

    output = ["--raw", "--format=s16le", f"--rate={RATE}", "--channels=1", "--latency-msec=40"]
    player = subprocess.Popen(["pacat", *output], stdin=subprocess.PIPE, bufsize=0)
    fcntl.fcntl(player.stdin, F_SETPIPE_SZ, PIPE_SIZE)
    # The output has to be open before the stream starts, or audio piles up.
    player.stdin.write(bytes(100 * BYTES_PER_MS))
    time.sleep(1)

    low_delay = ["-fflags", "nobuffer", "-flags", "low_delay", "-probesize", "32"]
    receiver = subprocess.Popen(
        ["ffmpeg", "-v", "error", "-nostdin", *low_delay, "-analyzeduration", "0"]
        + ["-rtsp_transport", "tcp", "-i", url]
        + ["-ac", "1", "-ar", str(RATE), "-f", "s16le", "-flush_packets", "1", "-"],
        stdout=subprocess.PIPE,
        bufsize=0,
    )
    fcntl.fcntl(receiver.stdout, F_SETPIPE_SZ, PIPE_SIZE)
    os.set_blocking(receiver.stdout.fileno(), False)
    os.set_blocking(player.stdin.fileno(), False)
    print("Playing, Ctrl+C stops", file=sys.stderr)

    waiting = b""
    try:
        while receiver.poll() is None and player.poll() is None:
            writers = [player.stdin] if waiting else []
            readable, writable, _ = select.select([receiver.stdout], writers, [], 1)
            if readable:
                waiting += receiver.stdout.read(65536) or b""
            if len(waiting) > LIMIT:
                waiting = waiting[(len(waiting) - KEEP) & ~1 :]
            if writable:
                try:
                    waiting = waiting[os.write(player.stdin.fileno(), waiting[:PIPE_SIZE]) :]
                except BlockingIOError:
                    pass
    except (KeyboardInterrupt, BrokenPipeError):
        pass
    finally:
        receiver.kill()
        player.kill()


if __name__ == "__main__":
    main()
