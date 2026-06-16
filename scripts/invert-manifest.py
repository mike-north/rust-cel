#!/usr/bin/env python3
"""Invert conformance/manifest.toml for the acceptance-test-driven migration.

For the new repo's seed PR, every conformance case must start life as
`unsupported` (skipped). Later library PRs walk individual clusters back to
`pass`. This script rewrites every `status = "..."` line to a chosen status
(default `unsupported`) and replaces each `reason` with a migration placeholder,
without disturbing the rest of the TOML.

It is deliberately line-oriented (not a TOML round-trip) so the diff stays
minimal and reviewable: only `status` and `reason` lines change.

Usage:
    # Seed: flip everything to unsupported (writes in place)
    scripts/invert-manifest.py

    # Preview without writing
    scripts/invert-manifest.py --check

    # Re-enable a cluster once its code lands (matches the features tag)
    scripts/invert-manifest.py --enable integer_math \
        --reason "Covered by the native integer arithmetic eval slice."

    # Point at a manifest in another checkout
    scripts/invert-manifest.py --manifest path/to/manifest.toml
"""
from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

DEFAULT_MANIFEST = "conformance/manifest.toml"
SEED_REASON = "Seeded as skipped for the staged migration; flipped to pass when the covering slice lands."

STATUS_RE = re.compile(r'^(\s*status\s*=\s*)"[^"]*"(\s*)$')
REASON_RE = re.compile(r'^(\s*reason\s*=\s*)"(?:[^"\\]|\\.)*"(\s*)$')
FEATURES_RE = re.compile(r'^\s*features\s*=\s*\[(.*)\]\s*$')


def toml_escape(text: str) -> str:
    return text.replace("\\", "\\\\").replace('"', '\\"')


def feature_tags(line: str) -> list[str]:
    m = FEATURES_RE.match(line)
    if not m:
        return []
    return re.findall(r'"([^"]*)"', m.group(1))


def rewrite(lines: list[str], *, target_status: str, reason: str,
            only_features: set[str] | None) -> tuple[list[str], int]:
    """Rewrite status/reason within each [[case]] block.

    A block is only touched when `only_features` is None (seed mode) or the
    block's `features` list intersects `only_features` (enable mode).
    """
    # Split into blocks delimited by `[[case]]` so we can decide per-case.
    out: list[str] = []
    changed = 0
    block: list[str] = []

    def flush(block_lines: list[str]) -> None:
        nonlocal changed
        if not block_lines:
            return
        tags = set()
        for ln in block_lines:
            tags.update(feature_tags(ln))
        touch = only_features is None or bool(tags & only_features)
        if touch:
            for i, ln in enumerate(block_lines):
                if STATUS_RE.match(ln):
                    block_lines[i] = STATUS_RE.sub(
                        rf'\g<1>"{target_status}"\g<2>', ln)
                    changed += 1
                elif REASON_RE.match(ln):
                    block_lines[i] = REASON_RE.sub(
                        rf'\g<1>"{toml_escape(reason)}"\g<2>', ln)
        out.extend(block_lines)

    in_case = False
    for line in lines:
        if line.lstrip().startswith("[[case]]"):
            if in_case:
                flush(block)
                block = []
            in_case = True
            block.append(line)
        elif in_case:
            block.append(line)
        else:
            out.append(line)
    if in_case:
        flush(block)
    return out, changed


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--manifest", default=DEFAULT_MANIFEST,
                    help=f"path to manifest.toml (default: {DEFAULT_MANIFEST})")
    ap.add_argument("--enable", metavar="FEATURE",
                    help="enable (status=pass) only cases whose features include FEATURE; "
                         "default seed mode flips ALL cases to unsupported")
    ap.add_argument("--status", default=None,
                    help="explicit target status (overrides seed/enable defaults)")
    ap.add_argument("--reason", default=None,
                    help="reason string to write for touched cases")
    ap.add_argument("--check", action="store_true",
                    help="report what would change without writing")
    args = ap.parse_args()

    path = Path(args.manifest)
    if not path.is_file():
        print(f"error: manifest not found: {path}", file=sys.stderr)
        return 2

    if args.enable:
        only = {args.enable}
        status = args.status or "pass"
        reason = args.reason or f"Covered by the migration slice for '{args.enable}'."
    else:
        only = None
        status = args.status or "unsupported"
        reason = args.reason or SEED_REASON

    original = path.read_text().splitlines(keepends=True)
    rewritten, changed = rewrite(original, target_status=status, reason=reason,
                                 only_features=only)

    mode = f"enable '{args.enable}'" if args.enable else "seed all"
    if args.check:
        print(f"[check] {mode}: would set status=\"{status}\" on {changed} case(s) in {path}")
        return 0

    path.write_text("".join(rewritten))
    print(f"{mode}: set status=\"{status}\" on {changed} case(s) in {path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
