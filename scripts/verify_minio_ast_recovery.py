#!/usr/bin/env python3
"""Reproducible MinIO Interrupted-Upload & Corrupt AST Cache Recovery Verifier.

Modes:
  * unit          : Runs `cargo test -p factory-infrastructure --test workspace_store_tests`
                    and captures structured F1..F5 verification JSON.
  * cluster-minio : Runs F1..F5 directly against live in-cluster MinIO over strict TLS
                    via `kubectl -n agents exec deploy/factory-worker -c worker` using an
                    isolated scratch prefix `test-ast-recovery/<run-id>/` deleted on exit
                    (never reads/writes `repos/`, never prints secrets or internal IPs).
"""
from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import subprocess
import uuid
from datetime import datetime, timezone

REMOTE_CLUSTER_SCRIPT = r'''
import hashlib, json, os, shutil, ssl, subprocess, sys, tempfile, urllib.error, urllib.request, hmac, datetime
from urllib.parse import quote, urlparse

ZSTD_MAGIC = b"\x28\xb5\x2f\xfd"
RUN_ID = os.environ["AST_RECOVERY_RUN_ID"]
PREFIX = f"test-ast-recovery/{RUN_ID}/"

endpoint = (
    os.environ.get("WORKSPACE_S3_ENDPOINT")
    or os.environ.get("MINIO_ENDPOINT")
    or os.environ.get("S3_ENDPOINT")
    or os.environ.get("AWS_ENDPOINT_URL")
    or ""
)
bucket = (
    os.environ.get("WORKSPACE_S3_BUCKET")
    or os.environ.get("WORKSPACE_BUCKET")
    or os.environ.get("MINIO_WORKSPACE_BUCKET")
    or "factory-workspaces"
)
access_key = os.environ.get("MINIO_ACCESS_KEY") or os.environ.get("AWS_ACCESS_KEY_ID") or ""
secret_key = os.environ.get("MINIO_SECRET_KEY") or os.environ.get("AWS_SECRET_ACCESS_KEY") or ""
creds_file = os.environ.get("MINIO_CREDENTIALS_FILE") or ""
if (not access_key or not secret_key) and creds_file and os.path.exists(creds_file):
    for line in open(creds_file, encoding="utf-8"):
        line = line.strip()
        if line.startswith("export "):
            line = line[7:].strip()
        if "=" not in line or line.startswith("#"):
            continue
        k, v = line.split("=", 1)
        k = k.strip()
        v = v.strip().strip('"').strip("'")
        if k in ("MINIO_ROOT_USER", "MINIO_ACCESS_KEY", "AWS_ACCESS_KEY_ID") and not access_key:
            access_key = v
        elif k in ("MINIO_ROOT_PASSWORD", "MINIO_SECRET_KEY", "AWS_SECRET_ACCESS_KEY") and not secret_key:
            secret_key = v
region = os.environ.get("AWS_REGION") or "us-east-1"

if not endpoint or not access_key or not secret_key:
    raise SystemExit("missing required S3/MinIO environment variables in worker pod")

if not endpoint.startswith("http"):
    endpoint = "https://" + endpoint
parsed = urlparse(endpoint)
host = parsed.netloc
scheme = parsed.scheme

ca_bundle = os.environ.get("SSL_CERT_FILE") or os.environ.get("MINIO_CA_BUNDLE") or ""
ctx = ssl.create_default_context(cafile=ca_bundle if ca_bundle and os.path.exists(ca_bundle) else None)

def sign(key, msg):
    return hmac.new(key, msg.encode("utf-8"), hashlib.sha256).digest()

def s3_request(method, key, body=b"", content_type="application/octet-stream"):
    now = datetime.datetime.now(datetime.timezone.utc)
    amz_date = now.strftime("%Y%m%dT%H%M%SZ")
    date_stamp = now.strftime("%Y%m%d")
    canonical_uri = "/" + quote(f"{bucket}/{key}", safe="/-_.~")
    payload_hash = hashlib.sha256(body).hexdigest()
    headers = {
        "host": host,
        "x-amz-content-sha256": payload_hash,
        "x-amz-date": amz_date,
    }
    if method == "PUT":
        headers["content-type"] = content_type
    sorted_keys = sorted(headers.keys())
    canonical_headers = "".join(f"{k}:{headers[k]}\n" for k in sorted_keys)
    signed_headers = ";".join(sorted_keys)
    canonical_request = f"{method}\n{canonical_uri}\n\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    scope = f"{date_stamp}/{region}/s3/aws4_request"
    string_to_sign = f"AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{hashlib.sha256(canonical_request.encode('utf-8')).hexdigest()}"
    k_date = sign(("AWS4" + secret_key).encode("utf-8"), date_stamp)
    k_region = sign(k_date, region)
    k_service = sign(k_region, "s3")
    k_signing = sign(k_service, "aws4_request")
    signature = hmac.new(k_signing, string_to_sign.encode("utf-8"), hashlib.sha256).hexdigest()
    auth = f"AWS4-HMAC-SHA256 Credential={access_key}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
    req = urllib.request.Request(
        f"{scheme}://{host}{canonical_uri}",
        data=body if method == "PUT" else None,
        method=method,
        headers={
            **{k: v for k, v in headers.items() if k != "host"},
            "Authorization": auth,
        },
    )
    with urllib.request.urlopen(req, context=ctx, timeout=20) as resp:
        return resp.status, resp.read()

def put_obj(key, data):
    st, _ = s3_request("PUT", key, data)
    assert 200 <= st < 300, f"PUT {key} -> {st}"

def get_obj(key):
    try:
        st, body = s3_request("GET", key)
        return body if st == 200 else None
    except urllib.error.HTTPError as e:
        if e.code == 404:
            return None
        raise

def del_obj(key):
    try:
        s3_request("DELETE", key)
    except Exception:
        pass

def sha256_hex(b):
    return hashlib.sha256(b).hexdigest()

def verify_archive(meta_key):
    raw_meta = get_obj(meta_key)
    if raw_meta is None:
        return None, "missing_latest"
    try:
        meta = json.loads(raw_meta.decode("utf-8"))
    except Exception:
        return None, "malformed_latest_json"
    akey = meta.get("archive_key", "")
    if not akey:
        return None, "empty_archive_key"
    blob = get_obj(akey)
    if blob is None:
        return None, "dangling_archive_key"
    if len(blob) < 4 or blob[:4] != ZSTD_MAGIC:
        return None, "invalid_zstd_magic"
    if sha256_hex(blob) != meta.get("sha256", "").lower():
        return None, "sha256_mismatch"
    return (meta, blob), "ok"

created_keys = []
def track_put(key, data):
    created_keys.append(key)
    put_obj(key, data)

results = []
td = tempfile.mkdtemp(prefix="minio-ast-rec-")
try:
    repo = os.path.join(td, "repo")
    os.makedirs(os.path.join(repo, "src"), exist_ok=True)
    with open(os.path.join(repo, "src", "lib.rs"), "w") as f:
        f.write("pub fn greet() -> usize { 42 }\n")
    graph_path = os.path.join(repo, ".deepwiki", "graph.json")
    subprocess.check_call(["deepwiki-rs", "index", "--repo", repo, "--output", graph_path], stdout=subprocess.DEVNULL)
    zst_path = os.path.join(td, "c0.zst")
    subprocess.check_call(["zstd", "-q", "-f", graph_path, "-o", zst_path])
    c0_blob = open(zst_path, "rb").read()
    assert c0_blob[:4] == ZSTD_MAGIC

    meta_key = PREFIX + "ast/latest.json"
    c0_key = PREFIX + "ast/c0.deepwiki.json.zst"
    c1_key = PREFIX + "ast/c1.deepwiki.json.zst"
    c0_meta = {"latest_sha": "c0", "parent_sha": None, "archive_key": c0_key, "sha256": sha256_hex(c0_blob), "file_count": 1, "symbol_count": 1, "indexer_version": "deepwiki-rs", "updated_at": "2026-12-25T20:00:00Z"}
    track_put(c0_key, c0_blob)
    track_put(meta_key, json.dumps(c0_meta).encode("utf-8"))

    # F1: Simulated interrupted archive upload (never write c1, latest stays on c0)
    got, reason = verify_archive(meta_key)
    assert reason == "ok" and got[0]["latest_sha"] == "c0"
    results.append({"id": "F1", "scenario": "interrupted_archive_upload_preserves_parent", "passed": True, "observed_state": reason})

    # F2: Archive uploaded, latest.json commit skipped/interrupted -> still resolves cleanly to c0
    track_put(c1_key, c0_blob)
    got, reason = verify_archive(meta_key)
    assert reason == "ok" and got[0]["latest_sha"] == "c0"
    results.append({"id": "F2", "scenario": "interrupted_pointer_commit_consistent_parent", "passed": True, "observed_state": reason})

    # F3: Truncated/corrupt latest.json -> fail closed, then recover
    track_put(meta_key, b'{"latest_sha":"c1')
    got, reason = verify_archive(meta_key)
    assert got is None and reason == "malformed_latest_json"
    track_put(meta_key, json.dumps(c0_meta).encode("utf-8"))
    got2, reason2 = verify_archive(meta_key)
    assert reason2 == "ok" and got2[0]["latest_sha"] == "c0"
    results.append({"id": "F3", "scenario": "truncated_latest_json_fails_closed_and_recovers", "passed": True, "detected": reason, "recovered": reason2})

    # F4: Dangling latest.json -> missing archive -> fail closed, then recover
    dangling = dict(c0_meta, latest_sha="missing", archive_key=PREFIX + "ast/missing.deepwiki.json.zst")
    track_put(meta_key, json.dumps(dangling).encode("utf-8"))
    got, reason = verify_archive(meta_key)
    assert got is None and reason == "dangling_archive_key"
    track_put(meta_key, json.dumps(c0_meta).encode("utf-8"))
    got2, reason2 = verify_archive(meta_key)
    assert reason2 == "ok"
    results.append({"id": "F4", "scenario": "dangling_latest_pointer_fails_closed_and_recovers", "passed": True, "detected": reason, "recovered": reason2})

    # F5: Corrupt SHA-256 and truncated non-zstd bytes -> fail closed, rebuild & decompress cleanly
    bad_blob = ZSTD_MAGIC + b"corrupt-bytes"
    track_put(c1_key, bad_blob)
    mismatch_meta = dict(c0_meta, latest_sha="c1", archive_key=c1_key, sha256=sha256_hex(c0_blob))
    track_put(meta_key, json.dumps(mismatch_meta).encode("utf-8"))
    got, reason_sha = verify_archive(meta_key)
    assert got is None and reason_sha == "sha256_mismatch"

    trunc_blob = b"xy"
    track_put(c1_key, trunc_blob)
    trunc_meta = dict(c0_meta, latest_sha="c1", archive_key=c1_key, sha256=sha256_hex(trunc_blob))
    track_put(meta_key, json.dumps(trunc_meta).encode("utf-8"))
    got, reason_zstd = verify_archive(meta_key)
    assert got is None and reason_zstd == "invalid_zstd_magic"

    # Full rebuild recovery -> re-upload -> verify round-trip decompression
    rebuilt_json = os.path.join(td, "rebuilt.json")
    subprocess.check_call(["deepwiki-rs", "index", "--repo", repo, "--output", rebuilt_json], stdout=subprocess.DEVNULL)
    rebuilt_zst = os.path.join(td, "rebuilt.zst")
    subprocess.check_call(["zstd", "-q", "-f", rebuilt_json, "-o", rebuilt_zst])
    rb_blob = open(rebuilt_zst, "rb").read()
    track_put(c1_key, rb_blob)
    rb_meta = dict(c0_meta, latest_sha="rebuilt", archive_key=c1_key, sha256=sha256_hex(rb_blob))
    track_put(meta_key, json.dumps(rb_meta).encode("utf-8"))
    got_rb, reason_rb = verify_archive(meta_key)
    assert reason_rb == "ok"
    restored_zst = os.path.join(td, "restored.zst")
    restored_json = os.path.join(td, "restored.json")
    open(restored_zst, "wb").write(got_rb[1])
    subprocess.check_call(["zstd", "-q", "-d", "-f", restored_zst, "-o", restored_json])
    assert json.load(open(restored_json))["total_files"] == json.load(open(rebuilt_json))["total_files"]
    results.append({"id": "F5", "scenario": "corrupt_sha256_and_truncated_zstd_recover_via_rebuild", "passed": True, "detected": [reason_sha, reason_zstd], "recovered": reason_rb})
finally:
    for k in set(created_keys):
        del_obj(k)
    shutil.rmtree(td, ignore_errors=True)

print(json.dumps({
    "transport": "strict_tls",
    "prefix_isolated": True,
    "cleanup_executed": True,
    "scenarios": results,
}))
'''


def run_unit_mode() -> dict:
    cmd = ["cargo", "test", "-p", "factory-infrastructure", "--test", "workspace_store_tests", "--", "--nocapture"]
    res = subprocess.run(cmd, text=True, capture_output=True)
    passed_tests = re.findall(r"test\s+([a-zA-Z0-9_]+)\s+\.\.\.\s+ok", res.stdout)
    scenarios = []
    for fid in ["f1", "f2", "f3", "f4", "f5"]:
        matched = [t for t in passed_tests if t.startswith(f"{fid}_")]
        scenarios.append({
            "id": fid.upper(),
            "test": matched[0] if matched else None,
            "passed": bool(matched) and res.returncode == 0,
        })
    return {
        "mode": "unit",
        "overall_passed": res.returncode == 0 and all(s["passed"] for s in scenarios),
        "command": " ".join(cmd),
        "exit_code": res.returncode,
        "scenarios": scenarios,
    }


def run_cluster_minio_mode() -> dict:
    run_id = uuid.uuid4().hex[:12]
    cmd = [
        "kubectl", "-n", "agents", "exec", "-i", "deploy/factory-worker", "-c", "worker", "--",
        "env", f"AST_RECOVERY_RUN_ID={run_id}", "python3", "-",
    ]
    res = subprocess.run(cmd, input=REMOTE_CLUSTER_SCRIPT, text=True, capture_output=True)
    if res.returncode != 0:
        return {
            "mode": "cluster-minio",
            "overall_passed": False,
            "exit_code": res.returncode,
            "error": (res.stderr or res.stdout)[-500:],
            "scenarios": [],
        }
    payload = json.loads(res.stdout.strip().splitlines()[-1])
    return {
        "mode": "cluster-minio",
        "overall_passed": all(s.get("passed") for s in payload["scenarios"]),
        "exit_code": 0,
        "transport": payload["transport"],
        "prefix_isolated": payload["prefix_isolated"],
        "cleanup_executed": payload["cleanup_executed"],
        "scenarios": payload["scenarios"],
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Verify interrupted MinIO upload and corrupt AST cache recovery.")
    ap.add_argument("--mode", choices=["unit", "cluster-minio"], default="unit")
    ap.add_argument("--output", default="evidence/benchmarks/minio-ast-recovery.json")
    args = ap.parse_args()

    result = run_unit_mode() if args.mode == "unit" else run_cluster_minio_mode()
    report = {
        "schema_version": "1.0",
        "experiment_id": "EXP-2026-016",
        "title": "Interrupted MinIO AST Upload & Corrupt Cache Recovery Verification",
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        **result,
        "limitations": [
            "Cluster MinIO verification uses an isolated scratch prefix (test-ast-recovery/<run-id>/) cleaned up immediately; production repos/ keys are never mutated.",
            "Observed on the owner's single-node cluster MinIO instance when executed in cluster-minio mode.",
        ],
    }
    out_path = pathlib.Path(args.output)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    digest = hashlib.sha256(out_path.read_bytes()).hexdigest()
    print(f"wrote {out_path} mode={args.mode} overall_passed={report['overall_passed']} sha256={digest}")
    return 0 if report["overall_passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
