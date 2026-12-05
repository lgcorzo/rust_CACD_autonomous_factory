#!/usr/bin/env python3
"""Deterministic documentation consistency checker for rust_CACD_autonomous_factory."""
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
README = (ROOT / "README.md").read_text(encoding="utf-8")

errors = []
for bad in ("SOC 2 Type II compliant", "EU AI Act compliant", "Firecracker micro-VM", "β", "Β·"):
    if bad in README:
        errors.append(f"README.md contains disallowed/stale string: {bad!r}")

if "5 durable Hatchet steps after Kafka ingestion (6 stages end to end)" not in README:
    errors.append("README.md missing canonical pipeline wording")

if errors:
    for e in errors:
        print(f"ERROR: {e}", file=sys.stderr)
    sys.exit(1)

print("OK: docs consistency checks passed.")
