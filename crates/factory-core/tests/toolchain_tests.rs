use factory_core::toolchain::{detect_toolchain, detect_toolchain_with_config, ResourceTier};
use std::fs;
use std::path::PathBuf;

fn temp_repo_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dg-toolchain-{}-{}", label, uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn detects_rust_python_node_go_and_unknown_from_disk() {
    let rust_dir = temp_repo_dir("rust");
    fs::write(rust_dir.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    let rust = detect_toolchain(&rust_dir).expect("rust detected");
    assert_eq!(rust.id, "rust");
    assert_eq!(rust.resource_tier, ResourceTier::Medium);
    let _ = fs::remove_dir_all(&rust_dir);

    let py_dir = temp_repo_dir("pyproject");
    fs::write(py_dir.join("pyproject.toml"), "[project]\nname = \"x\"\n").unwrap();
    assert_eq!(detect_toolchain(&py_dir).unwrap().id, "python");
    let _ = fs::remove_dir_all(&py_dir);

    let req_dir = temp_repo_dir("requirements");
    fs::write(req_dir.join("requirements.txt"), "pytest\n").unwrap();
    assert_eq!(detect_toolchain(&req_dir).unwrap().id, "python");
    let _ = fs::remove_dir_all(&req_dir);

    let node_dir = temp_repo_dir("node");
    fs::write(node_dir.join("package.json"), "{}\n").unwrap();
    assert_eq!(detect_toolchain(&node_dir).unwrap().id, "node");
    let _ = fs::remove_dir_all(&node_dir);

    let go_dir = temp_repo_dir("go");
    fs::write(go_dir.join("go.mod"), "module example.com/x\n").unwrap();
    assert_eq!(detect_toolchain(&go_dir).unwrap().id, "go");
    let _ = fs::remove_dir_all(&go_dir);

    let empty_dir = temp_repo_dir("empty");
    fs::write(empty_dir.join("README.md"), "# docs\n").unwrap();
    assert!(detect_toolchain(&empty_dir).is_none());
    let _ = fs::remove_dir_all(&empty_dir);
}

#[test]
fn applies_yaml_overrides_and_falls_back_gracefully() {
    let dir = temp_repo_dir("override");
    fs::write(dir.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    let cfg = dir.join("toolchains.yaml");
    fs::write(
        &cfg,
        "toolchains:\n  rust:\n    default_tier: large\n    test_cmd: \"cargo nextest run --offline\"\n",
    )
    .unwrap();

    let profile = detect_toolchain_with_config(&dir, Some(&cfg)).expect("rust detected");
    assert_eq!(profile.resource_tier, ResourceTier::Large);
    assert_eq!(profile.test_cmd, "cargo nextest run --offline");
    assert_eq!(profile.format_cmd, "rustfmt --edition 2021");

    // Missing or invalid config falls back cleanly to built-in defaults
    let fallback = detect_toolchain_with_config(&dir, Some(&dir.join("missing.yaml"))).unwrap();
    assert_eq!(fallback.resource_tier, ResourceTier::Medium);

    let _ = fs::remove_dir_all(&dir);
}
