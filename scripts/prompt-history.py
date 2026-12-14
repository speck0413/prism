#!/usr/bin/env python3
"""Regenerate crates/prism-core/src/defaults/prompt-history.txt: one line `name hash` for every
version of every shipped prompt template that git has ever held (`system` is system.md). Prism
uses it to tell a project's untouched older default from a copy the person edited. The hash is
FNV-1a 64 over the text with CRLF turned into LF and trailing whitespace removed, as in
templates.rs. Run from the repository root after adding or changing a shipped prompt, so the
version being replaced stays known."""
import subprocess, sys

D = "crates/prism-core/src/defaults/"

def fnv(text):
    h = 0xCBF29CE484222325
    for b in text.replace("\r\n", "\n").rstrip().encode():
        h = ((h ^ b) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return "%016x" % h

def git(*a):
    return subprocess.run(["git", *a], check=True, capture_output=True).stdout

files = subprocess.run(["git", "ls-files", D + "prompts", D + "owner/prompts", D + "system.md"],
                       check=True, capture_output=True, text=True).stdout.split()
out = set()
for f in files:
    rel = f[len(D):]
    name = "system" if rel == "system.md" else rel.split("prompts/", 1)[1][:-3]
    # `--follow --name-only` lists each commit with the path the file had in it.
    cur = None
    for line in git("log", "--follow", "--name-only", "--format=@%H", "--", f).decode().split("\n"):
        if line.startswith("@"):
            cur = line[1:]
        elif line and cur:
            try:
                out.add((name, fnv(git("show", f"{cur}:{line}").decode(errors="replace"))))
            except subprocess.CalledProcessError:
                pass
            cur = None
open(D + "prompt-history.txt", "w").write("".join(f"{n} {h}\n" for n, h in sorted(out)))
