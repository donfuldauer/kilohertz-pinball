"""Skip the optional Microsoft Ubuntu product feed on ephemeral hosted runners.

These jobs use Ubuntu packages. An HTTP 403 for the image's preinstalled
Microsoft feed otherwise breaks apt update, including Playwright's install.
Keep every mixed or unfamiliar file intact and let apt report any errors.
"""

import os
from pathlib import Path
import re
import subprocess

PRODUCT = r"https://packages\.microsoft\.com/ubuntu/[0-9]+\.[0-9]+/prod/?"


def dedicated(path):
    lines = [line.split("#", 1)[0].rstrip() for line in path.read_text().splitlines()]
    entries = [line for line in lines if line]
    if path.suffix == ".list":
        pattern = rf"\s*deb(?:-src)?\s+(?:\[[^]]+\]\s+)?{PRODUCT}\s+.+"
        return bool(entries) and all(re.fullmatch(pattern, line) for line in entries)
    # Deb822 continuation lines may contain additional URIs. Leave these alone.
    if any(line[0].isspace() for line in entries):
        return False
    uris = [line.partition(":")[2].strip() for line in entries
            if line.partition(":")[0].strip().lower() == "uris"]
    return bool(uris) and all(re.fullmatch(PRODUCT, uri) for uri in uris)


def prepare(directory):
    if (os.getenv("GITHUB_ACTIONS"), os.getenv("RUNNER_OS"),
            os.getenv("RUNNER_ENVIRONMENT")) != ("true", "Linux", "github-hosted"):
        return
    for path in directory.iterdir():
        if path.suffix not in {".list", ".sources"} or path.is_symlink() or not path.is_file():
            continue
        if dedicated(path):
            print(f"Excluding unused Microsoft product feed {path} for this hosted job")
            # Retain the original contents. Never run repository code as root.
            subprocess.run(["sudo", "mv", "-n", "--", str(path), f"{path}.disabled"], check=True)


if __name__ == "__main__":
    prepare(Path("/etc/apt/sources.list.d"))
