#!/usr/bin/env python3
"""Verify DESIGN.md hex color tokens and forbidden CPU-readback APIs in editor Rust sources.

Usage:
    python check_design_tokens.py <editor_src_dir>

Exit codes:
    0 - all required tokens present and zero forbidden APIs in non-comment code
    1 - missing token(s) or forbidden API violation(s) found
    2 - invalid CLI arguments or directory
"""

import re
import sys
from pathlib import Path

REQUIRED_TOKENS = [
    "0x121316",
    "0x141518",
    "0x1b1c20",
    "0x23252b",
    "0x2a2d35",
    "0x4a88c7",
    "0xe6e8ec",
    "0x8e94a0",
]

FORBIDDEN_APIS = ["RenderImage", "paint_image"]

RAW_STRING_START = re.compile(r'b?r(#*)"')
CHAR_LITERAL = re.compile(r"'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^\\'\n])'")


def strip_rust_comments(source: str) -> str:
    """Replace // and nested /* */ comments with spaces, preserving strings and newlines.

    Preserving newlines (and line lengths outside comments) keeps line numbers
    identical to the original source file.
    """
    out = []
    i = 0
    n = len(source)

    while i < n:
        ch = source[i]

        # Line comment
        if ch == "/" and i + 1 < n and source[i + 1] == "/":
            out.append("  ")
            i += 2
            while i < n and source[i] != "\n":
                out.append(" ")
                i += 1
            continue

        # Nested block comment
        if ch == "/" and i + 1 < n and source[i + 1] == "*":
            depth = 1
            out.append("  ")
            i += 2
            while i < n and depth > 0:
                if source[i] == "/" and i + 1 < n and source[i + 1] == "*":
                    depth += 1
                    out.append("  ")
                    i += 2
                elif source[i] == "*" and i + 1 < n and source[i + 1] == "/":
                    depth -= 1
                    out.append("  ")
                    i += 2
                else:
                    out.append("\n" if source[i] == "\n" else " ")
                    i += 1
            continue

        # Raw string literal: r"..." or r#"..."# or br#"..."#
        raw_match = RAW_STRING_START.match(source, i)
        if raw_match:
            hashes = raw_match.group(1)
            end_delim = '"' + hashes
            end_idx = source.find(end_delim, raw_match.end())
            if end_idx == -1:
                out.append(source[i:])
                break
            out.append(source[i:end_idx + len(end_delim)])
            i = end_idx + len(end_delim)
            continue

        # Regular or byte string literal: "..." or b"..."
        if ch == '"' or (ch == "b" and i + 1 < n and source[i + 1] == '"'):
            start = i
            i += 2 if ch == "b" else 1
            while i < n:
                if source[i] == "\\":
                    # Skip escaped character (keep newline if escaped)
                    out.append(source[start:i])
                    out.append(source[i])
                    if i + 1 < n:
                        out.append(source[i + 1])
                    i += 2
                    start = i
                    continue
                if source[i] == '"':
                    i += 1
                    break
                i += 1
            out.append(source[start:i])
            continue

        # Character literal (avoid treating lifetimes like 'a as char literals)
        if ch == "'":
            char_match = CHAR_LITERAL.match(source, i)
            if char_match:
                out.append(char_match.group(0))
                i = char_match.end()
                continue

        out.append(ch)
        i += 1

    return "".join(out)


def main(argv: list) -> int:
    if len(argv) != 2:
        print(f"Usage: {Path(argv[0]).name} <editor_src_dir>", file=sys.stderr)
        return 2

    src_dir = Path(argv[1])
    if not src_dir.is_dir():
        print(f"Error: <editor_src_dir> is not a valid directory: {src_dir}", file=sys.stderr)
        return 2

    rs_files = sorted(p for p in src_dir.rglob("*.rs") if p.is_file())

    # token -> list of (relative file path, occurrence count)
    token_hits = {tok: [] for tok in REQUIRED_TOKENS}
    violations = []

    for rs_file in rs_files:
        try:
            text = rs_file.read_text(encoding="utf-8", errors="replace")
        except OSError as exc:
            violations.append(f"{rs_file}:0: unable to read file: {exc}")
            continue

        rel = rs_file.relative_to(src_dir).as_posix()
        lower_text = text.lower()
        for tok in REQUIRED_TOKENS:
            count = lower_text.count(tok.lower())
            if count > 0:
                token_hits[tok].append((rel, count))

        stripped = strip_rust_comments(text)
        for line_no, line in enumerate(stripped.split("\n"), start=1):
            for api in FORBIDDEN_APIS:
                if api in line:
                    violations.append(
                        f"{rel}:{line_no}: forbidden CPU-readback API '{api}' in non-comment code"
                    )

    print(f"Scanned {len(rs_files)} .rs file(s) under {src_dir}")
    print("Required DESIGN.md tokens:")
    missing = []
    for tok in REQUIRED_TOKENS:
        hits = token_hits[tok]
        if hits:
            total_occ = sum(c for _, c in hits)
            sample = hits[0][0]
            print(f"  [OK]   {tok}: {total_occ} occurrence(s) across {len(hits)} file(s), e.g. {sample}")
        else:
            missing.append(tok)
            print(f"  [MISS] {tok}: NOT FOUND")

    if missing:
        print(f"ERROR: missing {len(missing)} required token(s): {', '.join(missing)}")

    if violations:
        print(f"ERROR: found {len(violations)} forbidden CPU-readback API violation(s):")
        for v in violations:
            print(f"  {v}")

    if missing or violations:
        print("RESULT: FAIL")
        return 1

    print("RESULT: PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
