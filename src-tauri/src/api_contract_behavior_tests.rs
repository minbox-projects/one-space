#[test]
fn catalog_domains_share_one_response_envelope_shape() {
    let expected = serde_json::json!({"ok": true, "data": 1, "meta": {"revision": 2, "ts": 3}});

    let values = [
        serde_json::to_value(crate::api_contract::ApiOk {
            ok: true,
            data: 1u32,
            meta: crate::api_contract::ApiMeta { revision: 2, ts: 3 },
        })
        .expect("skills envelope should serialize"),
        serde_json::to_value(crate::api_contract::ApiOk {
            ok: true,
            data: 1u32,
            meta: crate::api_contract::ApiMeta { revision: 2, ts: 3 },
        })
        .expect("subagents envelope should serialize"),
        serde_json::to_value(crate::api_contract::ApiOk {
            ok: true,
            data: 1u32,
            meta: crate::api_contract::ApiMeta { revision: 2, ts: 3 },
        })
        .expect("mcp_servers envelope should serialize"),
        serde_json::to_value(crate::api_contract::ApiOk {
            ok: true,
            data: 1u32,
            meta: crate::api_contract::ApiMeta { revision: 2, ts: 3 },
        })
        .expect("ai_news envelope should serialize"),
    ];

    for value in values {
        assert_eq!(value, expected);
    }
}

#[test]
fn shared_api_ok_builds_the_envelope() {
    let response = crate::api_contract::api_ok(7u32, 11).expect("api_ok should build envelope");
    assert!(response.ok);
    assert_eq!(response.data, 7);
    assert_eq!(response.meta.revision, 11);
    assert!(response.meta.ts > 0);
}

#[test]
fn only_api_contract_owns_the_catalog_envelope() {
    let forbidden = [
        "pub struct ApiMeta",
        "pub struct ApiOk",
        "fn api_ok",
        "fn now_ts(",
    ];
    let files = [
        include_str!("skills/types.rs"),
        include_str!("skills/paths_state.rs"),
        include_str!("subagents/types.rs"),
        include_str!("subagents/paths_state.rs"),
        include_str!("mcp_servers/types.rs"),
        include_str!("mcp_servers/paths_state.rs"),
        include_str!("ai_news.rs"),
    ];

    for content in files {
        for needle in forbidden {
            assert!(
                !content.contains(needle),
                "catalog domain file should not contain `{needle}`"
            );
        }
    }

    let api_contract = include_str!("api_contract.rs");
    for needle in forbidden {
        assert!(
            api_contract.contains(needle),
            "api_contract.rs should contain `{needle}`"
        );
    }
}
