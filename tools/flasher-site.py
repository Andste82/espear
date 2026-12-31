#!/usr/bin/env python3
"""Puts together the web page that flashes ESPear in the browser.

Each firmware directory holds the files that `cargo xtask flasher-image` and
the releases on GitHub contain. Subdirectories are searched as well.
"""

import argparse
import hashlib
import io
import json
import shutil
import tarfile
import urllib.request
from pathlib import Path

ESPTOOL_URL = "https://registry.npmjs.org/esptool-js/-/esptool-js-0.8.1.tgz"
ESPTOOL_SHA512 = (
    "a6bf82aee6080568ac76b33e064986ed163aed3a2b7e9ddd5f38d4be615d6e0d"
    "5681ae67f0a907d3ad89a057ff60e3bf1b1e0c44f1d8c86e6e7a3317c12ba7ad"
)
ROOT = Path(__file__).resolve().parent.parent


def add_esptool(site: Path) -> None:
    with urllib.request.urlopen(ESPTOOL_URL, timeout=60) as response:
        package = response.read()
    if hashlib.sha512(package).hexdigest() != ESPTOOL_SHA512:
        raise SystemExit("esptool-js has an unexpected checksum")
    with tarfile.open(fileobj=io.BytesIO(package)) as archive:
        for source, target in [
            ("package/bundle.js", "esptool.js"),
            ("package/LICENSE", "esptool.LICENSE.txt"),
        ]:
            (site / target).write_bytes(archive.extractfile(source).read())


def add_versions(site: Path) -> None:
    """Gives every version of a script its own address, so browsers never mix
    a new page with old scripts from their cache."""
    for script, user in [
        ("esptool.js", "flasher.js"),
        ("device.js", "flasher.js"),
        ("flasher.js", "index.html"),
    ]:
        version = hashlib.sha256((site / script).read_bytes()).hexdigest()[:12]
        text = (site / user).read_text()
        if text.count(f'{script}"') != 1:
            raise SystemExit(f"{user} has to load {script} exactly once")
        (site / user).write_text(text.replace(f'{script}"', f'{script}?v={version}"'))


def add_firmware(site: Path, channel: str, source: Path, name: str) -> dict:
    target = site / "firmware" / channel
    target.mkdir(parents=True)
    boards = []
    for description in sorted(source.rglob("*.json"), key=lambda path: path.name):
        board = json.loads(description.read_text())
        for part in board["parts"]:
            data = (description.parent / part["file"]).read_bytes()
            (target / part["file"]).write_bytes(data)
            part["size"] = len(data)
            part["sha256"] = hashlib.sha256(data).hexdigest()
        boards.append(board)
    if not boards:
        raise SystemExit(f"no firmware in {source}")
    print(f"{channel} {name}: {', '.join(board['board'] for board in boards)}")
    return {"name": name, "boards": boards}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="directory of the page, is replaced")
    for channel in ["release", "nightly"]:
        parser.add_argument(f"--{channel}", nargs=2, metavar=("DIRECTORY", "NAME"))
    options = parser.parse_args()

    site = options.output
    if site.exists():
        # Only ever replaces a page of this script.
        if any(site.iterdir()) and not (site / "firmware.json").exists():
            raise SystemExit(f"{site} contains something else")
        shutil.rmtree(site)
    shutil.copytree(ROOT / "web/flasher", site)
    add_esptool(site)
    add_versions(site)
    channels = {
        channel: add_firmware(site, channel, Path(given[0]), given[1])
        for channel in ["release", "nightly"]
        if (given := getattr(options, channel))
    }
    if not channels:
        parser.error("give --release or --nightly")
    (site / "firmware.json").write_text(json.dumps(channels, indent=1))


if __name__ == "__main__":
    main()
