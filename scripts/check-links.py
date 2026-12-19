#!/usr/bin/env python3
"""Check relative links in the repository documentation, website and examples.

The checker is stdlib-only so it can run in CI without installing anything. It
covers:

* Markdown links in the top-level READMEs, `docs/`, `examples/`, `website/`
  and the console docs;
* HTML `href` / `src` attributes in `website/index.html`;
* the document/example fetch paths and hash routes declared in
  `website/app.js`.

External URLs (`http:`, `https:`, `mailto:`) are ignored. Fragment-only links
are checked against the website's document/example ids where applicable.
Exit status is non-zero when any relative target is missing.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

MARKDOWN_GLOBS = [
    "README.md",
    "README.zh-CN.md",
    "CONTRIBUTING.md",
    "CHANGELOG.md",
    "docs/**/*.md",
    "frontend/README.md",
    "frontend/docs/**/*.md",
    "examples/**/*.md",
    "website/**/*.md",
]
HTML_FILES = ["website/index.html"]
JS_FILES = ["website/app.js"]

SKIP_SCHEMES = ("http:", "https:", "mailto:", "tel:", "data:", "javascript:")


def markdown_files() -> list[Path]:
    files: set[Path] = set()
    for pattern in MARKDOWN_GLOBS:
        files.update(p for p in ROOT.glob(pattern) if p.is_file())
    return sorted(files)


def strip_code(text: str) -> str:
    """Remove fenced blocks and inline code so code samples are not link-checked."""
    text = re.sub(r"^```.*?^```\s*$", "", text, flags=re.MULTILINE | re.DOTALL)
    text = re.sub(r"~~~.*?~~~", "", text, flags=re.DOTALL)
    text = re.sub(r"`[^`\n]*`", "", text)
    return text


def markdown_links(text: str):
    # Inline links/images [label](target) and reference definitions [id]: target.
    for match in re.finditer(r"!?\[[^\]]*\]\(([^)\n]+)\)", text):
        target = match.group(1).strip()
        if target.startswith("<") and ">" in target:
            target = target[1 : target.index(">")]
        else:
            target = target.split()[0] if target.split() else ""
        if target:
            yield target
    for match in re.finditer(r"^\s*\[[^\]]+\]:\s*(\S+)", text, flags=re.MULTILINE):
        yield match.group(1)


def resolve(base_file: Path, target: str):
    """Return a plain relative check target, or None when it should be skipped."""
    raw = target.strip()
    if raw.startswith("#") or raw.startswith("//"):
        return None
    if raw.lower().startswith(SKIP_SCHEMES):
        return None
    path_part = raw.split("#", 1)[0].split("?", 1)[0]
    if not path_part:
        return None
    path_part = path_part.replace("%20", " ").replace("%28", "(").replace("%29", ")")
    resolved = (base_file.parent / path_part).resolve()
    try:
        resolved.relative_to(ROOT)
    except ValueError:
        return None
    return resolved


def check_markdown(errors: list[str]) -> int:
    checked = 0
    for file in markdown_files():
        text = strip_code(file.read_text(encoding="utf-8", errors="replace"))
        for target in markdown_links(text):
            resolved = resolve(file, target)
            if resolved is None:
                continue
            checked += 1
            if not resolved.exists():
                errors.append(f"{file.relative_to(ROOT)}: missing relative link {target!r}")
    return checked


def check_html(errors: list[str]) -> int:
    checked = 0
    for rel in HTML_FILES:
        file = ROOT / rel
        text = file.read_text(encoding="utf-8", errors="replace")
        for attr, value in re.findall(r'\b(href|src)="([^"]+)"', text):
            resolved = resolve(file, value)
            if resolved is None:
                continue
            checked += 1
            if not resolved.exists():
                errors.append(f"{rel}: missing {attr} target {value!r}")
    return checked


def check_website_js(errors: list[str]) -> int:
    """Check data paths and the hash-route ids declared in website/app.js."""
    file = ROOT / "website" / "app.js"
    text = file.read_text(encoding="utf-8", errors="replace")
    checked = 0
    for target in re.findall(r'path:\s*"([^"]+)"', text):
        resolved = resolve(file, target)
        if resolved is None:
            continue
        checked += 1
        if not resolved.exists():
            errors.append(f"website/app.js: missing data path {target!r}")
    doc_ids = set(re.findall(r'\{ id: "([^"]+)", group: "', text))
    example_ids = set(re.findall(r'\{ id: "([^"]+)", path: "\.\./examples/', text))
    for route in re.findall(r'#docs/([a-z0-9-]+)', text):
        if doc_ids and route not in doc_ids:
            errors.append(f"website/app.js: #docs/{route} has no document entry")
    for route in re.findall(r'#examples/([a-z0-9-]+)', text):
        if example_ids and route not in example_ids:
            errors.append(f"website/app.js: #examples/{route} has no example entry")
    return checked


def main() -> int:
    errors: list[str] = []
    checked = check_markdown(errors) + check_html(errors) + check_website_js(errors)
    if errors:
        print(f"link check: {len(errors)} problem(s) across {checked} relative targets", file=sys.stderr)
        for problem in errors:
            print(f"  - {problem}", file=sys.stderr)
        return 1
    print(f"link check: OK — {checked} relative targets checked")
    return 0


if __name__ == "__main__":
    sys.exit(main())
