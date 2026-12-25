use factory_application::workflows::circuit_breaker::{
    CircuitBreakerGuard, CircuitBreakerStatus, SwarmCircuitBreakerGuard, SwarmFreezeReason,
    compute_diff_hash,
};
use factory_core::security::SastScanResult;
use factory_core::security::frozen_repos::enforce_writable_repo;

#[test]
fn frozen_repo_guard_fails_closed() {
    assert!(enforce_writable_repo("lgcorzo/kes", false).is_err());
    assert!(enforce_writable_repo("LGCORZO/KES", false).is_err());
    assert!(enforce_writable_repo("lgcorzo/fastapi-autogen-team", true).is_err());
    assert!(enforce_writable_repo("lgcorzo/fastapi-autogen-team", false).is_ok());
}

#[test]
fn circuit_breaker_trips_on_three_failures_and_duplicate_diff() {
    let mut guard = CircuitBreakerGuard::new(3, 8.0);
    let diff1 = "+ let password = \"secret111\"; eval(x);";
    let diff2 = "+ let password = \"secret222\"; eval(x);";
    let diff3 = "+ let password = \"secret333\"; eval(x);";

    assert!(matches!(
        guard.evaluate_diff(diff1).0,
        CircuitBreakerStatus::Retrying { attempt: 1, .. }
    ));
    assert!(matches!(
        guard.evaluate_diff(diff2).0,
        CircuitBreakerStatus::Retrying { attempt: 2, .. }
    ));
    assert!(matches!(
        guard.evaluate_diff(diff3).0,
        CircuitBreakerStatus::AgentStuck { .. }
    ));
    assert!(guard.is_tripped());

    let mut dup_guard = CircuitBreakerGuard::new(3, 8.0);
    let h1 = compute_diff_hash(diff1);
    let h2 = compute_diff_hash(diff1);
    assert_eq!(h1, h2);
    assert!(matches!(
        dup_guard.evaluate_diff(diff1).0,
        CircuitBreakerStatus::Retrying { attempt: 1, .. }
    ));
    assert!(matches!(
        dup_guard.evaluate_diff(diff1).0,
        CircuitBreakerStatus::AgentStuck { .. }
    ));
    assert!(dup_guard.is_tripped());
}

#[test]
fn swarm_circuit_breaker_trips_on_spend_velocity() {
    let mut swarm = SwarmCircuitBreakerGuard::new(10.0);
    let reason = swarm.evaluate_spend(1.0, 5.0, 1.25, &["lane-1".to_string()]);
    assert!(matches!(
        reason,
        Some(SwarmFreezeReason::BurnVelocityExceeded { .. })
    ));
    assert!(swarm.is_frozen());
}

#[test]
fn sast_scan_fails_closed_on_secrets_and_rce() {
    let unsafe_diff = "+ let api_key = \"sk-proj-supersecretvalue123456\";\n+ eval(user_input);";
    let res = SastScanResult::inspect_diff(unsafe_diff);
    assert!(!res.is_safe);
    assert!(res.critical_vulnerabilities_detected);
    assert!(!res.passes_gate());
}
