#!/usr/bin/env python3
"""Checks that links between the docs lead somewhere, also to the right heading. Prints the ones that don't."""
import re
import subprocess
import sys
from pathlib import Path

root = Path(__file__).resolve().parent.parent
LINK = re.compile(r"\]\(([^)\s]+)\)")
CODE = re.compile(r"^```.*?^```", re.M | re.S)


def anchors(path: Path) -> set[str]:
    """What GitHub calls the headings of a file."""
    found: dict[str, int] = {}
    names = set()
    for title in re.findall(r"^#+ (.+)$", CODE.sub("", path.read_text()), re.M):
        title = re.sub(r"\]\([^)]*\)", "]", title).lower()
        name = re.sub(r"[^\w\- ]", "", title).strip().replace(" ", "-")
        count = found.get(name, 0)
        found[name] = count + 1
        names.add(f"{name}-{count}" if count else name)
    return names


# Also new files, but nothing that git ignores, such as packages.
listed = subprocess.run(
    ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "*.md"],
    cwd=root, capture_output=True, text=True, check=True,
).stdout
files = [root / name for name in listed.split("\0") if name and (root / name).exists()]
# Guides that are written into other people's folders, and skills of others.
files = [file for file in files if not {".agents", ".claude", "vendor", "guide", "publish"} & set(file.relative_to(root).parts)]

wrong = []
for file in files:
    for link in LINK.findall(CODE.sub("", file.read_text())):
        if re.match(r"[a-z]+:", link):
            continue
        path, _, anchor = link.partition("#")
        target = (file.parent / path).resolve() if path else file
        if not target.exists():
            wrong.append(f"{file.relative_to(root)}: {link} doesn't exist")
        elif anchor and target.suffix == ".md" and anchor not in anchors(target):
            wrong.append(f"{file.relative_to(root)}: {link} has no such heading")

print("\n".join(wrong) or f"All links in {len(files)} files lead somewhere.")
sys.exit(bool(wrong))
