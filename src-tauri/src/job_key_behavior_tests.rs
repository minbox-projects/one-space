#[test]
fn shared_guard_keeps_domains_independent() {
    let key = uuid::Uuid::new_v4().to_string();

    let skills = crate::job_key::acquire_job_key("skills", key.clone())
        .expect("skills acquire must not fail")
        .expect("skills acquire must succeed for a fresh key");
    let subagents = crate::job_key::acquire_job_key("subagents", key.clone())
        .expect("subagents acquire must not fail")
        .expect("subagents acquire must succeed for the same key in another namespace");

    assert!(
        crate::job_key::acquire_job_key("skills", key.clone())
            .expect("duplicate skills acquire must not fail")
            .is_none(),
        "duplicate acquire within the skills namespace must be rejected"
    );

    drop(skills);

    assert!(
        crate::job_key::acquire_job_key("skills", key.clone())
            .expect("re-acquire must not fail")
            .is_some(),
        "re-acquiring the released skills key must succeed"
    );

    drop(subagents);
}

#[test]
fn only_job_key_module_owns_the_registry() {
    for source in [
        include_str!("skills/types.rs"),
        include_str!("subagents/types.rs"),
        include_str!("mcp_servers/paths_state.rs"),
    ] {
        assert!(
            !source.contains("struct JobKeyGuard"),
            "domain modules must not declare their own JobKeyGuard"
        );
        assert!(
            !source.contains("static RUNNING_JOB_KEYS"),
            "domain modules must not declare their own running-key registry"
        );
    }

    let registry = include_str!("job_key.rs");
    assert!(
        registry.contains("struct JobKeyGuard"),
        "job_key.rs must own JobKeyGuard"
    );
    assert!(
        registry.contains("static RUNNING_JOB_KEYS"),
        "job_key.rs must own RUNNING_JOB_KEYS"
    );
}
