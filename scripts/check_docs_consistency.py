#!/usr/bin/env python3
"""Deterministic documentation consistency checker for rust_CACD_autonomous_factory."""
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
TARGETS = [ROOT / "README.md", *(ROOT / "wiki").rglob("*.md")]

DISALLOWED = (
    "SOC 2 Type II compliant",
    "EU AI Act compliant",
    "Firecracker micro-VM",
    "6-phase DAG",
    "6-Phase DAG",
    "6-phase Hatchet DAG",
    "6-Phase Hatchet DAG",
    "β",
    "Β·",
)

errors = []
for path in TARGETS:
    if not path.is_file():
        continue
    text = path.read_text(encoding="utf-8")
    rel = path.relative_to(ROOT)
    for bad in DISALLOWED:
        if bad in text:
            errors.append(f"{rel} contains disallowed/stale string: {bad!r}")

readme = (ROOT / "README.md").read_text(encoding="utf-8")
if "5 durable Hatchet steps after Kafka ingestion (6 stages end to end)" not in readme:
    errors.append("README.md missing canonical pipeline wording")

if errors:
    for e in errors[:25]:
        print(f"ERROR: {e}", file=sys.stderr)
    sys.exit(1)

print(f"OK: docs consistency checks passed across {len(TARGETS)} files.")
