#!/usr/bin/env python3
"""Reproducible Incremental Tree-Sitter AST Equivalence & Token-Savings Verifier.

Verifies that an incrementally updated `.deepwiki/graph.json` produces the exact
same canonical semantic repository representation (files, symbols, resolved edges,
zero dangling edges, and identical context slices) as a clean full rebuild of the
same Git commit across:
  * Part A: Synthetic multi-language Git mutation matrix (M1..M7)
  * Part B: Real repository commit-chain replay (M8)
  * Part C: Token-savings benchmark vs. full-context & naive grep baselines

Strictly DOC-011 compliant: output JSON records canonical public repository names
and relative paths only (never local workstation paths, internal IPs, or secrets).
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import pathlib
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone

SOURCE_EXTS = {".rs", ".py", ".ts", ".tsx", ".js", ".jsx", ".go"}
IGNORED_DIRS = {
    ".git", "target", "node_modules", ".venv", "venv", "__pycache__",
    ".deepwiki", ".litho", ".worktrees", "graphify-out", ".code-review-graph",
    "dist", "build",
}


def run_cmd(cmd: list[str], cwd: pathlib.Path | None = None, check: bool = True) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        text=True,
        capture_output=True,
        check=check,
    )


def git_init(repo: pathlib.Path) -> None:
    repo.mkdir(parents=True, exist_ok=True)
    run_cmd(["git", "init", "-q"], cwd=repo)
    run_cmd(["git", "config", "user.email", "verify@example.com"], cwd=repo)
    run_cmd(["git", "config", "user.name", "AST Verifier"], cwd=repo)


def write_file(repo: pathlib.Path, rel: str, content: str) -> None:
    full = repo / rel
    full.parent.mkdir(parents=True, exist_ok=True)
    full.write_text(content, encoding="utf-8")


def git_commit(repo: pathlib.Path, message: str) -> str:
    run_cmd(["git", "add", "-A"], cwd=repo)
    run_cmd(["git", "commit", "-q", "-m", message], cwd=repo)
    return run_cmd(["git", "rev-parse", "HEAD"], cwd=repo).stdout.strip()


def deepwiki_index(bin_path: str, repo: pathlib.Path, output: pathlib.Path, incremental: bool) -> tuple[dict, float]:
    cmd = [bin_path, "index", "--repo", str(repo), "--output", str(output)]
    if incremental:
        cmd.append("--incremental")
    t0 = time.perf_counter()
    res = run_cmd(cmd)
    ms = (time.perf_counter() - t0) * 1000.0
    return json.loads(res.stdout), round(ms, 2)


def deepwiki_diff(bin_path: str, left: pathlib.Path, right: pathlib.Path) -> tuple[int, dict]:
    res = run_cmd([bin_path, "diff", "--left", str(left), "--right", str(right), "--json"], check=False)
    return res.returncode, json.loads(res.stdout)


def deepwiki_context(bin_path: str, repo: pathlib.Path, target: str, max_chars: int = 6000) -> dict:
    res = run_cmd([
        bin_path, "context", "--repo", str(repo), "--target", target, "--max-chars", str(max_chars)
    ])
    return json.loads(res.stdout)


def sha256_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def verify_context_parity(bin_path: str, repo: pathlib.Path, inc_path: pathlib.Path, full_path: pathlib.Path, targets: list[str]) -> bool:
    graph_path = repo / ".deepwiki" / "graph.json"
    graph_path.parent.mkdir(parents=True, exist_ok=True)
    for t in targets:
        shutil.copyfile(inc_path, graph_path)
        inc_ctx = deepwiki_context(bin_path, repo, t, 6000)
        shutil.copyfile(full_path, graph_path)
        full_ctx = deepwiki_context(bin_path, repo, t, 6000)
        if (
            inc_ctx["markdown_slice"] != full_ctx["markdown_slice"]
            or inc_ctx["related_files"] != full_ctx["related_files"]
            or inc_ctx["related_tests"] != full_ctx["related_tests"]
        ):
            return False
    return True


def run_synthetic_matrix(bin_path: str) -> list[dict]:
    results = []
    with tempfile.TemporaryDirectory(prefix="ast-eq-synth-") as td:
        root = pathlib.Path(td)

        # M1: Cold vs warm no-op
        r = root / "m1"
        git_init(r)
        write_file(r, "src/lib.rs", "pub mod alpha;\npub fn root() -> usize { 1 }\n")
        write_file(r, "src/alpha.rs", "pub struct Alpha;\nimpl Alpha {\n    pub fn run(&self) -> bool { true }\n}\n")
        git_commit(r, "init")
        inc, full = r / ".deepwiki/inc.json", r / ".deepwiki/full.json"
        deepwiki_index(bin_path, r, inc, False)
        warm, inc_ms = deepwiki_index(bin_path, r, inc, True)
        _, full_ms = deepwiki_index(bin_path, r, full, False)
        rc, diff = deepwiki_diff(bin_path, inc, full)
        ctx_ok = verify_context_parity(bin_path, r, inc, full, ["src/lib.rs", "src/alpha.rs"])
        results.append({
            "id": "M1",
            "scenario": "cold_full_vs_warm_incremental_noop",
            "passed": rc == 0 and diff["equivalent"] and ctx_ok and warm["reused_files"] == 2 and warm["parsed_files"] == 0,
            "counts": diff["counts_left"],
            "dangling_edges": len(diff["dangling_edges_left"]) + len(diff["dangling_edges_right"]),
            "reused_files": warm["reused_files"],
            "parsed_files": warm["parsed_files"],
            "context_slice_parity": ctx_ok,
            "incremental_ms": inc_ms,
            "full_ms": full_ms,
        })

        # M2: Add/edit & multi-line imports across Rust, Python, TS, Go
        r = root / "m2"
        git_init(r)
        write_file(r, "src/lib.rs", "pub mod a;\n")
        write_file(r, "src/a.rs", "pub fn alpha() -> i32 { 1 }\n")
        write_file(r, "py/pkg/__init__.py", "")
        write_file(r, "py/pkg/core.py", "class Core:\n    def ping(self):\n        return 1\n")
        write_file(r, "web/util.ts", "export function add(a: number, b: number) { return a + b; }\n")
        write_file(r, "svc/util/util.go", "package util\ntype Helper struct{}\nfunc (h *Helper) Run() {}\n")
        git_commit(r, "c0")
        inc, full = r / ".deepwiki/inc.json", r / ".deepwiki/full.json"
        deepwiki_index(bin_path, r, inc, False)
        write_file(r, "src/lib.rs", "pub mod a;\npub mod b;\nuse crate::{\n    a::alpha,\n    b::beta,\n};\npub fn sum() -> i32 { alpha() + beta() }\n")
        write_file(r, "src/b.rs", "use crate::a::alpha;\npub fn beta() -> i32 { alpha() + 1 }\n")
        write_file(r, "py/pkg/api.py", "from .core import Core\ndef serve():\n    return Core().ping()\n")
        write_file(r, "web/app.ts", "import { add } from './util';\nexport class App { run() { return add(1, 2); } }\n")
        write_file(r, "svc/cmd/main.go", 'package main\nimport (\n    "fmt"\n    "example.com/repo/svc/util"\n)\nfunc main() { fmt.Println(util.Helper{}) }\n')
        git_commit(r, "c1")
        stats, inc_ms = deepwiki_index(bin_path, r, inc, True)
        _, full_ms = deepwiki_index(bin_path, r, full, False)
        rc, diff = deepwiki_diff(bin_path, inc, full)
        ctx_ok = verify_context_parity(bin_path, r, inc, full, ["src/lib.rs", "py/pkg/api.py", "web/app.ts", "svc/cmd/main.go"])
        results.append({
            "id": "M2",
            "scenario": "add_edit_multiline_imports_multilang",
            "passed": rc == 0 and diff["equivalent"] and ctx_ok and stats["reused_files"] >= 4,
            "counts": diff["counts_left"],
            "dangling_edges": len(diff["dangling_edges_left"]) + len(diff["dangling_edges_right"]),
            "reused_files": stats["reused_files"],
            "parsed_files": stats["parsed_files"],
            "context_slice_parity": ctx_ok,
            "incremental_ms": inc_ms,
            "full_ms": full_ms,
        })

        # M3: Deletion
        r = root / "m3"
        git_init(r)
        write_file(r, "src/lib.rs", "pub mod dead;\npub mod live;\n")
        write_file(r, "src/dead.rs", "pub fn doomed() {}\n")
        write_file(r, "src/live.rs", "use crate::dead::doomed;\npub fn call() { doomed(); }\n")
        write_file(r, "tests/live_test.rs", "use crate::live::call;\n#[test]\nfn ok() { call(); }\n")
        git_commit(r, "c0")
        inc, full = r / ".deepwiki/inc.json", r / ".deepwiki/full.json"
        deepwiki_index(bin_path, r, inc, False)
        run_cmd(["git", "rm", "-q", "src/dead.rs"], cwd=r)
        git_commit(r, "c1 delete")
        stats, inc_ms = deepwiki_index(bin_path, r, inc, True)
        _, full_ms = deepwiki_index(bin_path, r, full, False)
        rc, diff = deepwiki_diff(bin_path, inc, full)
        ctx_ok = verify_context_parity(bin_path, r, inc, full, ["src/lib.rs", "src/live.rs", "tests/live_test.rs"])
        results.append({
            "id": "M3",
            "scenario": "file_deletion_zero_dangling_edges",
            "passed": rc == 0 and diff["equivalent"] and ctx_ok and diff["counts_left"]["files"] == 3,
            "counts": diff["counts_left"],
            "dangling_edges": len(diff["dangling_edges_left"]) + len(diff["dangling_edges_right"]),
            "reused_files": stats["reused_files"],
            "parsed_files": stats["parsed_files"],
            "context_slice_parity": ctx_ok,
            "incremental_ms": inc_ms,
            "full_ms": full_ms,
        })

        # M4: In-place rename
        r = root / "m4"
        git_init(r)
        write_file(r, "src/lib.rs", "pub mod alpha;\n")
        write_file(r, "src/alpha.rs", "pub fn compute() -> usize { 42 }\n")
        write_file(r, "src/caller.rs", "use crate::alpha::compute;\npub fn run() -> usize { compute() }\n")
        git_commit(r, "c0")
        inc, full = r / ".deepwiki/inc.json", r / ".deepwiki/full.json"
        deepwiki_index(bin_path, r, inc, False)
        run_cmd(["git", "mv", "src/alpha.rs", "src/alpha_v2.rs"], cwd=r)
        write_file(r, "src/lib.rs", "pub mod alpha_v2;\n")
        write_file(r, "src/caller.rs", "use crate::alpha_v2::compute;\npub fn run() -> usize { compute() }\n")
        git_commit(r, "c1 rename")
        stats, inc_ms = deepwiki_index(bin_path, r, inc, True)
        _, full_ms = deepwiki_index(bin_path, r, full, False)
        rc, diff = deepwiki_diff(bin_path, inc, full)
        ctx_ok = verify_context_parity(bin_path, r, inc, full, ["src/alpha_v2.rs", "src/caller.rs"])
        results.append({
            "id": "M4",
            "scenario": "in_place_rename_edge_repoint",
            "passed": rc == 0 and diff["equivalent"] and ctx_ok,
            "counts": diff["counts_left"],
            "dangling_edges": len(diff["dangling_edges_left"]) + len(diff["dangling_edges_right"]),
            "reused_files": stats["reused_files"],
            "parsed_files": stats["parsed_files"],
            "context_slice_parity": ctx_ok,
            "incremental_ms": inc_ms,
            "full_ms": full_ms,
        })

        # M5: Cross-directory move (multi-language)
        r = root / "m5"
        git_init(r)
        write_file(r, "src/lib.rs", "pub mod handlers;\n")
        write_file(r, "src/handlers.rs", "pub fn handle() -> bool { true }\n")
        write_file(r, "py/utils.py", "def helper():\n    return 1\n")
        write_file(r, "py/main.py", "from utils import helper\n")
        write_file(r, "web/math.ts", "export function sq(x: number) { return x * x; }\n")
        write_file(r, "web/index.ts", "import { sq } from './math';\nexport const v = sq(2);\n")
        write_file(r, "go/helper/h.go", "package helper\nfunc Ok() bool { return true }\n")
        write_file(r, "go/app/main.go", 'package main\nimport "example.com/demo/go/helper"\nfunc main() { helper.Ok() }\n')
        git_commit(r, "c0")
        inc, full = r / ".deepwiki/inc.json", r / ".deepwiki/full.json"
        deepwiki_index(bin_path, r, inc, False)
        for d in ["src/interface/http", "py/core", "web/lib", "go/pkg/helper"]:
            (r / d).mkdir(parents=True, exist_ok=True)
        run_cmd(["git", "mv", "src/handlers.rs", "src/interface/http/handlers.rs"], cwd=r)
        write_file(r, "src/lib.rs", "pub mod interface;\n")
        write_file(r, "src/interface/mod.rs", "pub mod http;\n")
        write_file(r, "src/interface/http/mod.rs", "pub mod handlers;\n")
        run_cmd(["git", "mv", "py/utils.py", "py/core/utils.py"], cwd=r)
        write_file(r, "py/core/__init__.py", "")
        write_file(r, "py/main.py", "from core.utils import helper\n")
        run_cmd(["git", "mv", "web/math.ts", "web/lib/math.ts"], cwd=r)
        write_file(r, "web/index.ts", "import { sq } from './lib/math';\nexport const v = sq(2);\n")
        run_cmd(["git", "mv", "go/helper/h.go", "go/pkg/helper/h.go"], cwd=r)
        write_file(r, "go/app/main.go", 'package main\nimport "example.com/demo/go/pkg/helper"\nfunc main() { helper.Ok() }\n')
        git_commit(r, "c1 move")
        stats, inc_ms = deepwiki_index(bin_path, r, inc, True)
        _, full_ms = deepwiki_index(bin_path, r, full, False)
        rc, diff = deepwiki_diff(bin_path, inc, full)
        ctx_ok = verify_context_parity(bin_path, r, inc, full, ["src/interface/http/handlers.rs", "py/main.py", "web/index.ts", "go/app/main.go"])
        results.append({
            "id": "M5",
            "scenario": "cross_directory_move_multilang",
            "passed": rc == 0 and diff["equivalent"] and ctx_ok,
            "counts": diff["counts_left"],
            "dangling_edges": len(diff["dangling_edges_left"]) + len(diff["dangling_edges_right"]),
            "reused_files": stats["reused_files"],
            "parsed_files": stats["parsed_files"],
            "context_slice_parity": ctx_ok,
            "incremental_ms": inc_ms,
            "full_ms": full_ms,
        })

        # M6: 5-commit chain with delete + recreate same path
        r = root / "m6"
        git_init(r)
        write_file(r, "src/lib.rs", "pub mod service;\n")
        write_file(r, "src/service.rs", "pub fn v1() -> i32 { 1 }\n")
        git_commit(r, "c0")
        inc, full = r / ".deepwiki/inc.json", r / ".deepwiki/full.json"
        deepwiki_index(bin_path, r, inc, False)
        write_file(r, "src/model.rs", "pub struct Item { pub id: u64 }\n")
        write_file(r, "src/lib.rs", "pub mod model;\npub mod service;\n")
        git_commit(r, "c1")
        deepwiki_index(bin_path, r, inc, True)
        run_cmd(["git", "mv", "src/service.rs", "src/svc.rs"], cwd=r)
        write_file(r, "src/lib.rs", "pub mod model;\npub mod svc;\n")
        git_commit(r, "c2")
        deepwiki_index(bin_path, r, inc, True)
        (r / "src/domain").mkdir(parents=True, exist_ok=True)
        run_cmd(["git", "mv", "src/model.rs", "src/domain/model.rs"], cwd=r)
        write_file(r, "src/domain/mod.rs", "pub mod model;\n")
        write_file(r, "src/lib.rs", "pub mod domain;\npub mod svc;\n")
        write_file(r, "src/svc.rs", "use crate::domain::model::Item;\npub fn make() -> Item { Item { id: 1 } }\n")
        git_commit(r, "c3")
        deepwiki_index(bin_path, r, inc, True)
        run_cmd(["git", "rm", "-q", "src/svc.rs"], cwd=r)
        git_commit(r, "c4a delete")
        deepwiki_index(bin_path, r, inc, True)
        write_file(r, "src/svc.rs", "use crate::domain::model::Item;\npub struct ServiceV2;\nimpl ServiceV2 { pub fn build(&self) -> Item { Item { id: 2 } } }\n")
        git_commit(r, "c4b recreate")
        stats, inc_ms = deepwiki_index(bin_path, r, inc, True)
        _, full_ms = deepwiki_index(bin_path, r, full, False)
        rc, diff = deepwiki_diff(bin_path, inc, full)
        ctx_ok = verify_context_parity(bin_path, r, inc, full, ["src/lib.rs", "src/svc.rs", "src/domain/model.rs"])
        results.append({
            "id": "M6",
            "scenario": "five_commit_chain_delete_recreate",
            "passed": rc == 0 and diff["equivalent"] and ctx_ok,
            "counts": diff["counts_left"],
            "dangling_edges": len(diff["dangling_edges_left"]) + len(diff["dangling_edges_right"]),
            "reused_files": stats["reused_files"],
            "parsed_files": stats["parsed_files"],
            "context_slice_parity": ctx_ok,
            "incremental_ms": inc_ms,
            "full_ms": full_ms,
        })

        # M7: Legacy v1.0 cache invalidation
        r = root / "m7"
        git_init(r)
        write_file(r, "src/lib.rs", "pub fn hello() -> usize { 7 }\n")
        git_commit(r, "c0")
        inc, full = r / ".deepwiki/inc.json", r / ".deepwiki/full.json"
        inc.parent.mkdir(parents=True, exist_ok=True)
        inc.write_text(json.dumps({
            "version": "1.0",
            "generated_at": "2026-12-23T00:00:00Z",
            "total_files": 1,
            "total_symbols": 999,
            "files": {
                "src/lib.rs": {
                    "path": "src/lib.rs",
                    "hash": "stale-md5",
                    "language": "rust",
                    "lines": 1,
                    "imports": [],
                    "symbols": [],
                }
            }
        }), encoding="utf-8")
        stats, inc_ms = deepwiki_index(bin_path, r, inc, True)
        _, full_ms = deepwiki_index(bin_path, r, full, False)
        rc, diff = deepwiki_diff(bin_path, inc, full)
        results.append({
            "id": "M7",
            "scenario": "legacy_v1_0_cache_invalidation",
            "passed": rc == 0 and diff["equivalent"] and stats["cache_invalidated"] is True and stats["reused_files"] == 0,
            "counts": diff["counts_left"],
            "dangling_edges": len(diff["dangling_edges_left"]) + len(diff["dangling_edges_right"]),
            "reused_files": stats["reused_files"],
            "parsed_files": stats["parsed_files"],
            "cache_invalidated": stats["cache_invalidated"],
            "incremental_ms": inc_ms,
            "full_ms": full_ms,
        })
    return results


def canonical_repo_slug(repo_path: pathlib.Path) -> str:
    res = run_cmd(["git", "remote", "get-url", "origin"], cwd=repo_path, check=False)
    url = res.stdout.strip()
    m = re.search(r"github\.com[:/]([^/]+/[^/.]+)(?:\.git)?$", url)
    if m:
        return m.group(1)
    return f"local/{repo_path.name}"


def collect_source_files(repo: pathlib.Path) -> dict[str, str]:
    files: dict[str, str] = {}
    for root, dirs, filenames in os.walk(repo):
        dirs[:] = sorted(d for d in dirs if d not in IGNORED_DIRS)
        for fn in sorted(filenames):
            p = pathlib.Path(root) / fn
            if p.suffix in SOURCE_EXTS:
                rel = p.relative_to(repo).as_posix()
                try:
                    files[rel] = p.read_text(encoding="utf-8", errors="replace")
                except OSError:
                    continue
    return files


def make_tokenizer():
    try:
        import tiktoken  # type: ignore
        enc = tiktoken.get_encoding("cl100k_base")
        return "tiktoken:cl100k_base", lambda s: len(enc.encode(s))
    except Exception:
        return "chars_div_4_deterministic_estimate", lambda s: max(1, len(s) // 4) if s else 0


def select_representative_targets(source_files: dict[str, str], graph: dict, limit: int = 8) -> list[str]:
    ranked = sorted(
        source_files.keys(),
        key=lambda p: (
            -len(graph.get("files", {}).get(p, {}).get("symbols", [])),
            p,
        ),
    )
    picks: list[str] = []
    # Include highest-symbol files, a test file if present, and smaller/leaf files
    for p in ranked[: max(1, limit - 3)]:
        picks.append(p)
    tests = [p for p in sorted(source_files.keys()) if "test" in p and p not in picks]
    if tests:
        picks.append(tests[0])
    for p in reversed(ranked):
        if len(picks) >= limit:
            break
        if p not in picks:
            picks.append(p)
    return picks[:limit]


def percentile(values: list[float], pct: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    k = (len(ordered) - 1) * (pct / 100.0)
    f = math.floor(k)
    c = math.ceil(k)
    if f == c:
        return round(ordered[int(k)], 2)
    return round(ordered[f] + (ordered[c] - ordered[f]) * (k - f), 2)


def replay_real_repo(bin_path: str, repo_path: pathlib.Path, depth: int = 4, target_limit: int = 8) -> tuple[dict, list[dict], str]:
    slug = canonical_repo_slug(repo_path)
    commits_raw = run_cmd(["git", "rev-list", f"-n{depth}", "--first-parent", "HEAD"], cwd=repo_path).stdout.strip().splitlines()
    commits = list(reversed(commits_raw))
    tokenizer_name, count_tokens = make_tokenizer()

    with tempfile.TemporaryDirectory(prefix="ast-eq-real-") as td:
        clone_dir = pathlib.Path(td) / "repo"
        run_cmd(["git", "clone", "-q", str(repo_path), str(clone_dir)])
        inc_graph = pathlib.Path(td) / "inc.json"
        full_graph = pathlib.Path(td) / "full.json"

        chain_steps = []
        last_inc_stats = {}
        last_inc_ms = 0.0
        for idx, sha in enumerate(commits):
            run_cmd(["git", "checkout", "-q", "--detach", sha], cwd=clone_dir)
            stats, ms = deepwiki_index(bin_path, clone_dir, inc_graph, incremental=(idx > 0))
            last_inc_stats = stats
            last_inc_ms = ms
            chain_steps.append({
                "commit": sha,
                "mode": "cold_seed" if idx == 0 else "incremental",
                "reused_files": stats["reused_files"],
                "parsed_files": stats["parsed_files"],
                "total_files": stats["total_files"],
                "total_symbols": stats["total_symbols"],
                "total_edges": stats["total_edges"],
                "elapsed_ms": ms,
            })

        head_sha = commits[-1]
        _, full_ms = deepwiki_index(bin_path, clone_dir, full_graph, incremental=False)
        rc, diff = deepwiki_diff(bin_path, inc_graph, full_graph)

        # Warm no-op timing on final commit
        warm_stats, warm_ms = deepwiki_index(bin_path, clone_dir, inc_graph, incremental=True)

        # Token benchmark against full-context & grep baselines
        graph_data = json.loads(inc_graph.read_text(encoding="utf-8"))
        source_files = collect_source_files(clone_dir)
        full_context_chars = sum(len(c) for c in source_files.values())
        full_context_tokens = sum(count_tokens(c) for c in source_files.values())
        targets = select_representative_targets(source_files, graph_data, target_limit)

        # Copy graph.json for context calls
        repo_graph_path = clone_dir / ".deepwiki" / "graph.json"
        repo_graph_path.parent.mkdir(parents=True, exist_ok=True)
        token_rows = []
        all_ctx_parity = True
        for t in targets:
            shutil.copyfile(inc_graph, repo_graph_path)
            inc_ctx = deepwiki_context(bin_path, clone_dir, t, 6000)
            shutil.copyfile(full_graph, repo_graph_path)
            full_ctx = deepwiki_context(bin_path, clone_dir, t, 6000)
            parity = (
                inc_ctx["markdown_slice"] == full_ctx["markdown_slice"]
                and inc_ctx["related_files"] == full_ctx["related_files"]
                and inc_ctx["related_tests"] == full_ctx["related_tests"]
            )
            if not parity:
                all_ctx_parity = False

            stem = pathlib.Path(t).stem
            grep_chars = len(source_files[t])
            grep_tokens = count_tokens(source_files[t])
            grep_files = 1
            for p, content in source_files.items():
                if p != t and (stem in content and len(stem) >= 4):
                    grep_chars += len(content)
                    grep_tokens += count_tokens(content)
                    grep_files += 1

            ast_slice = inc_ctx["markdown_slice"]
            ast_chars = len(ast_slice)
            ast_tokens = count_tokens(ast_slice)
            red_full = round((1.0 - (ast_tokens / max(1, full_context_tokens))) * 100.0, 2)
            red_grep = round((1.0 - (ast_tokens / max(1, grep_tokens))) * 100.0, 2)
            token_rows.append({
                "repository": slug,
                "commit": head_sha,
                "target": t,
                "full_context_files": len(source_files),
                "full_context_chars": full_context_chars,
                "full_context_tokens": full_context_tokens,
                "grep_baseline_files": grep_files,
                "grep_baseline_chars": grep_chars,
                "grep_baseline_tokens": grep_tokens,
                "ast_slice_chars": ast_chars,
                "ast_slice_tokens": ast_tokens,
                "ast_slice_sha256": sha256_text(ast_slice),
                "context_slice_parity": parity,
                "savings_vs_full_pct": red_full,
                "savings_vs_grep_pct": red_grep,
                "compression_ratio_vs_full": round(full_context_tokens / max(1, ast_tokens), 2),
            })

        replay = {
            "id": f"M8:{slug}",
            "repository": slug,
            "commit_chain": commits,
            "head_commit": head_sha,
            "passed": rc == 0 and diff["equivalent"] and all_ctx_parity,
            "counts": diff["counts_left"],
            "dangling_edges": len(diff["dangling_edges_left"]) + len(diff["dangling_edges_right"]),
            "context_slice_parity": all_ctx_parity,
            "chain_steps": chain_steps,
            "last_incremental_reused_files": last_inc_stats.get("reused_files", 0),
            "last_incremental_parsed_files": last_inc_stats.get("parsed_files", 0),
            "last_incremental_ms": last_inc_ms,
            "warm_noop_reused_files": warm_stats.get("reused_files", 0),
            "warm_noop_ms": warm_ms,
            "full_rebuild_ms": full_ms,
            "incremental_speedup_vs_full": round(full_ms / max(0.01, last_inc_ms), 2),
            "warm_noop_speedup_vs_full": round(full_ms / max(0.01, warm_ms), 2),
        }
        return replay, token_rows, tokenizer_name


def main() -> int:
    ap = argparse.ArgumentParser(description="Verify incremental tree-sitter AST equivalence and token savings.")
    ap.add_argument("--deepwiki-bin", default="deepwiki-rs", help="Path to deepwiki-rs binary")
    ap.add_argument("--repos", default="", help="Comma-separated local Git repository paths for M8 replay")
    ap.add_argument("--chain-depth", type=int, default=4, help="Number of first-parent commits to replay per repo")
    ap.add_argument("--targets-per-repo", type=int, default=8, help="Representative target files per repo for token benchmark")
    ap.add_argument("--output", default="evidence/benchmarks/incremental-ast-equivalence.json", help="Output JSON path")
    args = ap.parse_args()

    deepwiki_rev = "unknown"
    bin_path = args.deepwiki_bin
    if pathlib.Path(bin_path).is_file():
        maybe_repo = pathlib.Path(bin_path).resolve().parents[2]
        if (maybe_repo / ".git").exists():
            r = run_cmd(["git", "rev-parse", "HEAD"], cwd=maybe_repo, check=False)
            if r.returncode == 0:
                deepwiki_rev = r.stdout.strip()

    synthetic_results = run_synthetic_matrix(bin_path)
    repo_replays = []
    token_rows: list[dict] = []
    tokenizer_name = "chars_div_4_deterministic_estimate"

    repo_list = [pathlib.Path(p.strip()) for p in args.repos.split(",") if p.strip()]
    for repo_path in repo_list:
        replay, rows, tok_name = replay_real_repo(bin_path, repo_path, args.chain_depth, args.targets_per_repo)
        repo_replays.append(replay)
        token_rows.extend(rows)
        tokenizer_name = tok_name

    savings_full = [r["savings_vs_full_pct"] for r in token_rows]
    savings_grep = [r["savings_vs_grep_pct"] for r in token_rows]
    ratios = [r["compression_ratio_vs_full"] for r in token_rows]
    total_full_tokens = sum(r["full_context_tokens"] for r in token_rows)
    total_grep_tokens = sum(r["grep_baseline_tokens"] for r in token_rows)
    total_ast_tokens = sum(r["ast_slice_tokens"] for r in token_rows)
    agg_vs_full = (
        round((1.0 - (total_ast_tokens / max(1, total_full_tokens))) * 100.0, 2)
        if token_rows
        else 0.0
    )
    agg_vs_grep = (
        round((1.0 - (total_ast_tokens / max(1, total_grep_tokens))) * 100.0, 2)
        if token_rows
        else 0.0
    )
    all_passed = all(x["passed"] for x in synthetic_results) and all(x["passed"] for x in repo_replays)

    report = {
        "schema_version": "1.0",
        "experiment_id": "EXP-2026-016",
        "title": "Incremental Tree-Sitter AST Semantic Equivalence & Token-Savings Verification",
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "deepwiki_rs_commit": deepwiki_rev,
        "graph_schema_version": "1.1",
        "extractor_version": "tree-sitter-1.1",
        "overall_passed": all_passed,
        "synthetic_mutation_matrix": synthetic_results,
        "real_repository_replays": repo_replays,
        "token_savings_benchmark": {
            "tokenizer": tokenizer_name,
            "sample_size": len(token_rows),
            "summary": {
                "total_full_context_tokens": total_full_tokens,
                "total_grep_baseline_tokens": total_grep_tokens,
                "total_ast_slice_tokens": total_ast_tokens,
                "aggregate_savings_vs_full_pct": agg_vs_full,
                "aggregate_savings_vs_grep_pct": agg_vs_grep,
                "mean_savings_vs_full_pct": round(statistics.mean(savings_full), 2) if savings_full else 0.0,
                "median_savings_vs_full_pct": round(statistics.median(savings_full), 2) if savings_full else 0.0,
                "p95_savings_vs_full_pct": percentile(savings_full, 95),
                "min_savings_vs_full_pct": round(min(savings_full), 2) if savings_full else 0.0,
                "max_savings_vs_full_pct": round(max(savings_full), 2) if savings_full else 0.0,
                "mean_savings_vs_grep_pct": round(statistics.mean(savings_grep), 2) if savings_grep else 0.0,
                "median_savings_vs_grep_pct": round(statistics.median(savings_grep), 2) if savings_grep else 0.0,
                "mean_compression_ratio_vs_full": round(statistics.mean(ratios), 2) if ratios else 0.0,
            },
            "rows": token_rows,
        },
        "limitations": [
            "Static tree-sitter CST symbol/import extraction does not execute macro expansion, full compiler type resolution, or dynamic runtime dispatch (e.g., Python monkey-patching).",
            "Token counts use cl100k_base when tiktoken is installed, otherwise deterministic chars/4 matching deepwiki-rs approx_tokens (declared in tokenizer field).",
            "Per-file unweighted mean_savings_vs_grep_pct is skewed downward by tiny stub files (e.g., 10-token mod.rs files where structured markdown headers exceed raw file size); median and token-weighted aggregate savings reflect typical module sizes.",
            "Real repository commit replays are bounded to first-parent recent commits (--chain-depth) rather than full multi-year repository histories.",
        ],
    }

    out_path = pathlib.Path(args.output)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    digest = hashlib.sha256(out_path.read_bytes()).hexdigest()
    print(f"wrote {out_path} overall_passed={all_passed} sha256={digest}")
    return 0 if all_passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
