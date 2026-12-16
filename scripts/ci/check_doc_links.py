#!/usr/bin/env python3
"""Check that relative links in the repository's Markdown files resolve.

For every Markdown file tracked by git, each relative link target (Markdown `[text](target)`
and HTML `href`/`src` attributes) must name an existing file or directory, and an anchor into a
Markdown file must match one of its headings. URLs with a scheme, and links inside code blocks
and code spans, are not checked.

Usage: check_doc_links.py [REPO_ROOT]. Exits 1 and lists the broken links if there are any.
"""

import os
import re
import subprocess
import sys

MD_LINK = re.compile(r"\]\(\s*<?([^)\s>]+)>?(?:\s+\"[^\"]*\")?\s*\)")
HTML_LINK = re.compile(r"\b(?:href|src)=\"([^\"]+)\"")
FENCE = re.compile(r"^(```|~~~).*?^\1", re.S | re.M)
CODE_SPAN = re.compile(r"(`+)(?!`).*?(?<!`)\1(?!`)", re.S)
HEADING = re.compile(r"^#{1,6}\s+(.*?)\s*#*\s*$", re.M)
EXPLICIT_ANCHOR = re.compile(r"<a\s+(?:name|id)=\"([^\"]+)\"")


def slug(heading):
    """GitHub's anchor for a heading: lowercase, punctuation dropped, spaces to hyphens."""
    text = re.sub(r"<[^>]+>", "", heading)
    text = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", text)
    text = text.strip().lower()
    text = re.sub(r"[^\w\- ]", "", text)
    return text.replace(" ", "-")


def anchors(text):
    """Every anchor GitHub generates for a Markdown document, with -1, -2 for repeats."""
    seen = {}
    result = set(EXPLICIT_ANCHOR.findall(text))
    for heading in HEADING.findall(FENCE.sub("", text)):
        base = slug(heading)
        count = seen.get(base, 0)
        seen[base] = count + 1
        result.add(base if count == 0 else f"{base}-{count}")
    return result


def tracked_markdown(root):
    out = subprocess.run(
        ["git", "ls-files", "-z", "--", "*.md"],
        cwd=root, check=True, capture_output=True, text=True,
    ).stdout
    return [path for path in out.split("\0") if path]


def broken_links(root, files):
    cache = {}

    def anchors_of(path):
        if path not in cache:
            with open(path, encoding="utf-8") as handle:
                cache[path] = anchors(handle.read())
        return cache[path]

    problems = []
    for rel in files:
        path = os.path.join(root, rel)
        if not os.path.exists(path):
            continue
        with open(path, encoding="utf-8") as handle:
            text = handle.read()
        prose = CODE_SPAN.sub("", FENCE.sub("", text))
        targets = MD_LINK.findall(prose) + HTML_LINK.findall(prose)
        for target in targets:
            if re.match(r"^[a-zA-Z][a-zA-Z0-9+.-]*:", target) or target.startswith("//"):
                continue
            file_part, _, anchor = target.partition("#")
            if file_part:
                base = root if file_part.startswith("/") else os.path.dirname(path)
                resolved = os.path.normpath(os.path.join(base, file_part.lstrip("/")))
            else:
                resolved = path
            if not os.path.exists(resolved):
                problems.append(f"{rel}: {target}: no such file")
            elif anchor and resolved.endswith(".md") and os.path.isfile(resolved):
                if anchor.lower() not in anchors_of(resolved):
                    problems.append(f"{rel}: {target}: no such heading")
    return problems


def main(argv):
    root = os.path.abspath(argv[1] if len(argv) > 1 else ".")
    problems = broken_links(root, tracked_markdown(root))
    for problem in problems:
        print(problem)
    if problems:
        print(f"{len(problems)} broken link(s)", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
