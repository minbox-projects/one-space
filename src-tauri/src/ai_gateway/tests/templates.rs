//! Behavior tests for the provider-template data model, snapshot parsing,
//! manual model-list sync and model maintenance semantics.
//!
//! These tests pin the public boundary: templates ship no models and no prices,
//! a template declares an optional model-list URL, a sync replaces the template
//! list from that URL with source-wins display name/protocol and a locally owned
//! enabled flag, and a sync deletes the derived mappings of every model the
//! template stopped listing (recording each removed model in the provider's
//! ignored set and deleting its provider-scoped price row) while leaving kept,
//! manual and other-template mappings untouched.

use crate::ai_gateway::commands::{
    build_gateway_provider, execute_template_sync,
    execute_template_sync_at_generation_with_fetch, record_template_mappings_retired_messages,
    TemplateSyncExecution, TerminalSyncProfile, TEMPLATE_SYNC_MESSAGE_INPUTS,
};
use crate::ai_gateway::templates::{
    apply_create_provider_from_template, apply_delete_provider_model,
    apply_delete_provider_template, apply_restore_provider_model,
    apply_template_sync_from_body, apply_template_sync_with,
    apply_template_sync_with_notices, apply_upsert_provider_template, builtin_templates,
    fetch_qianfan_token_plan_models_with, fetch_template_models_with, find_builtin_template,
    parse_template_snapshot, provider_template_views, template_sync_key, ProviderRetirementNotice,
    ProviderTemplateView,
};
use crate::ai_gateway::types_config::{
    ErrorStrategy, Currency, GatewayConfig, GatewayKey, GatewayUpstreamProvider, KeyFailureKind,
    ModelMapping, ModelPrice, ProviderTemplate, ProviderTemplateModel, ProviderTemplateState,
    QuotaStrategy, SyncStrategy, TerminalSyncRecord, TransportStrategy, UpstreamKey,
    UpstreamProtocol,
};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex};

const SYNC_URL: &str = "https://tpl.example.com/v1/models";

fn template_model(
    upstream_model: &str,
    display_name: Option<&str>,
    protocol: Option<UpstreamProtocol>,
    enabled: bool,
) -> ProviderTemplateModel {
    ProviderTemplateModel {
        upstream_model: upstream_model.to_string(),
        display_name: display_name.map(str::to_string),
        protocol,
        enabled,
        ..ProviderTemplateModel::default()
    }
}

fn template_with_models(
    id: &str,
    models_url: Option<&str>,
    protocol: UpstreamProtocol,
    models: Vec<ProviderTemplateModel>,
) -> ProviderTemplate {
    ProviderTemplate {
        id: id.to_string(),
        name: "Test Template".to_string(),
        description: String::new(),
        base_url: "https://tpl.example.com/v1".to_string(),
        protocol,
        source: models_url.map(str::to_string).unwrap_or_default(),
        models_url: models_url.map(str::to_string),
        models,
        icon: None,
        ..ProviderTemplate::default()
    }
}

fn seed_template(config: &mut GatewayConfig, template: ProviderTemplate) {
    config.provider_templates.push(ProviderTemplateState {
        template_id: template.id.clone(),
        template: Some(template),
        synced_at: None,
        source: None,
    });
}

fn seeded_config(
    protocol: UpstreamProtocol,
    models: Vec<ProviderTemplateModel>,
) -> GatewayConfig {
    let mut config = GatewayConfig::default();
    seed_template(
        &mut config,
        template_with_models("t", Some(SYNC_URL), protocol, models),
    );
    config
}

fn sync_models(body: Value) -> Vec<ProviderTemplateModel> {
    let mut config = seeded_config(UpstreamProtocol::ChatCompletions, vec![]);
    let view = apply_template_sync_with(&mut config, "t", |_t| Ok(body.to_string()), |_n| Ok(()))
        .expect("the payload shape must parse");
    view.template.models
}

fn bound_provider(id: &str, template_id: &str) -> GatewayUpstreamProvider {
    GatewayUpstreamProvider {
        id: id.to_string(),
        name: "Test Template".to_string(),
        base_url: "https://tpl.example.com/v1".to_string(),
        template_id: Some(template_id.to_string()),
        ..GatewayUpstreamProvider::default()
    }
}

fn mapping_for(model: &ProviderTemplateModel, template: &ProviderTemplate) -> ModelMapping {
    let effective = model.protocol.unwrap_or(template.protocol);
    ModelMapping {
        local_model: model.upstream_model.clone(),
        upstream_model: model.upstream_model.clone(),
        enabled: model.enabled,
        protocol: if effective == UpstreamProtocol::ChatCompletions {
            // Test providers use the default `ChatCompletions` protocol, so an
            // effective `ChatCompletions` is stored as follow-the-provider.
            None
        } else {
            Some(effective)
        },
        display_name: model.display_name.clone(),
        reasoning_efforts: Vec::new(),
        context_window: None,
        auto_disabled: false,
        disabled_reason: None,
        disabled_at: None,
        consecutive_failures: 0,
        last_error_at: None,
    }
}

fn model_mapping(upstream_model: &str) -> ModelMapping {
    ModelMapping {
        local_model: upstream_model.to_string(),
        upstream_model: upstream_model.to_string(),
        enabled: true,
        protocol: None,
        display_name: None,
        reasoning_efforts: Vec::new(),
        context_window: None,
        auto_disabled: false,
        disabled_reason: None,
        disabled_at: None,
        consecutive_failures: 0,
        last_error_at: None,
    }
}

fn price_row(provider_id: &str, upstream_model: &str) -> ModelPrice {
    ModelPrice {
        provider_id: Some(provider_id.to_string()),
        upstream_model: upstream_model.to_string(),
        input: 1.0,
        ..ModelPrice::default()
    }
}

fn find_mapping<'a>(
    provider: &'a GatewayUpstreamProvider,
    upstream_model: &str,
) -> Option<&'a ModelMapping> {
    provider
        .mappings
        .iter()
        .find(|mapping| mapping.upstream_model == upstream_model)
}

fn find_price_row<'a>(
    config: &'a GatewayConfig,
    provider_id: &str,
    upstream_model: &str,
) -> Option<&'a ModelPrice> {
    config.model_prices.iter().find(|row| {
        row.provider_id.as_deref() == Some(provider_id) && row.upstream_model == upstream_model
    })
}

// ---------------------------------------------------------------------------
// Built-in snapshot and template model shape (REQ-001, REQ-002)
// ---------------------------------------------------------------------------

/// AC-001 / REQ-001 / REQ-002: the built-in snapshot ships both templates, each
/// declaring its official model-list URL as both `models_url` and `source`;
/// CommandCode ships no models while OpenCode Go ships its declaration baseline.
#[test]
fn builtin_templates_declare_their_model_list_urls() {
    let templates = builtin_templates().expect("built-in templates must parse");
    let ids: Vec<&str> = templates.iter().map(|template| template.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "commandcode-go",
            "commandcode-goat",
            "commandcode-pro",
            "commandcode-max",
            "opencode-go",
            "opencode-zen-free",
            "qianfan-token-plan-openai",
            "qianfan-token-plan-anthropic",
        ],
        "the four CommandCode plan templates must precede the OpenCode templates, followed by the two Qianfan templates, in tier order"
    );

    for (id, name) in [
        ("commandcode-go", "CommandCode Go"),
        ("commandcode-goat", "CommandCode GOAT"),
        ("commandcode-pro", "CommandCode Pro"),
        ("commandcode-max", "CommandCode Max"),
    ] {
        let plan = templates
            .iter()
            .find(|template| template.id == id)
            .unwrap_or_else(|| panic!("the {id} template must exist"));
        let value = serde_json::to_value(plan).expect("serialize the plan template");
        assert_eq!(plan.name, name, "{id} display name");
        assert_eq!(plan.base_url, "https://api.commandcode.ai/provider/v1", "{id} base URL");
        assert_eq!(value["protocol"], json!("chat_completions"), "{id} protocol");
        assert_eq!(value["sync_strategy"], json!("generic"), "{id} sync strategy");
        assert_eq!(value["quota_strategy"], json!("commandcode"), "{id} quota strategy");
        assert_eq!(value["error_strategy"], json!("generic"), "{id} error strategy");
        assert_eq!(plan.source, "https://api.commandcode.ai/provider/v1/models", "{id} source");
        assert_eq!(
            plan.models_url.as_deref(),
            Some("https://api.commandcode.ai/provider/v1/models"),
            "{id} model-list URL"
        );
        assert_eq!(plan.icon.as_deref(), Some("commandcode"), "{id} icon");
        assert!(plan.models.is_empty(), "{id} must ship no models");
    }
    assert!(
        !ids.contains(&"commandcode"),
        "the legacy commandcode template must be removed"
    );

    let go = templates
        .iter()
        .find(|template| template.id == "opencode-go")
        .expect("the opencode-go template must exist");
    let zen_free = templates
        .iter()
        .find(|template| template.id == "opencode-zen-free")
        .expect("the opencode-zen-free template must exist");

    assert_eq!(
        go.models_url.as_deref(),
        Some("https://opencode.ai/zen/go/v1/models")
    );
    assert_eq!(
        go.source, "https://opencode.ai/zen/go/v1/models",
        "the source must equal the model-list URL"
    );
    assert_eq!(go.icon.as_deref(), Some("opencode"));

    assert_eq!(zen_free.base_url, "https://opencode.ai/inference/openai/v1");
    assert_eq!(zen_free.source, "https://opencode.ai/zen/v1/models");
    assert_eq!(zen_free.models_url, Some("https://opencode.ai/zen/v1/models".to_string()));
    assert_eq!(zen_free.icon.as_deref(), Some("opencode"));
    assert_eq!(
        zen_free.transport_strategy,
        TransportStrategy::OpencodeZenSidecar
    );

    let qianfan_openai = templates
        .iter()
        .find(|template| template.id == "qianfan-token-plan-openai")
        .expect("the qianfan-token-plan-openai template must exist");
    let qianfan_anthropic = templates
        .iter()
        .find(|template| template.id == "qianfan-token-plan-anthropic")
        .expect("the qianfan-token-plan-anthropic template must exist");
    assert_eq!(
        qianfan_openai.models_url.as_deref(),
        Some("https://qianfan.baidubce.com/v2/tokenplan/personal/models")
    );
    assert_eq!(
        qianfan_anthropic.models_url.as_deref(),
        Some("https://qianfan.baidubce.com/v2/tokenplan/personal/models")
    );

    let expected = [
        ("big-pickle", "zen-free-big-pickle"),
        ("beam-free", "zen-free-beam"),
        ("mimo-v2.6-flash-free", "zen-free-mimo"),
        ("nemotron-3.5-super-vl-free", "zen-free-nemotron-vl"),
        ("nemotron-3.5-lightning-free", "zen-free-nemotron-lightning"),
        ("deepseek-v4.1-flash-free", "zen-free-deepseek"),
        ("glm-5.3-flash-free", "zen-free-glm"),
        ("flint-40b-free", "zen-free-flint-40b"),
    ];
    assert_eq!(zen_free.models.len(), 8);
    for (upstream, local) in expected {
        let model = zen_free
            .models
            .iter()
            .find(|model| model.upstream_model == upstream)
            .expect("model present");
        assert_eq!(model.local_model.as_deref(), Some(local));
    }

    let glm = zen_free
        .models
        .iter()
        .find(|model| model.upstream_model == "glm-5.3-flash-free")
        .expect("glm model present");
    assert_eq!(glm.display_name.as_deref(), Some("Zen GLM-5.3-Flash Free"));
    assert_eq!(
        glm.reasoning_efforts,
        vec!["low".to_string(), "high".to_string(), "max".to_string()]
    );

    let beam = zen_free
        .models
        .iter()
        .find(|model| model.upstream_model == "beam-free")
        .expect("beam model present");
    assert_eq!(beam.display_name.as_deref(), Some("Zen Beam Free"));
    assert_eq!(
        beam.reasoning_efforts,
        vec![
            "low".to_string(),
            "medium".to_string(),
            "high".to_string(),
            "xhigh".to_string(),
            "max".to_string()
        ]
    );

    for id in [
        "commandcode-go",
        "commandcode-goat",
        "commandcode-pro",
        "commandcode-max",
        "opencode-go",
        "opencode-zen-free",
        "qianfan-token-plan-openai",
        "qianfan-token-plan-anthropic",
    ] {
        assert_eq!(
            find_builtin_template(id)
                .unwrap_or_else(|_| panic!("{id} must resolve"))
                .id,
            id
        );
    }
}

/// AC-001 / REQ-002: before any sync both built-in views fall back to the
/// snapshot and carry a model-list URL equal to the source; CommandCode exposes
/// no models while OpenCode Go exposes its declaration baseline.
#[test]
fn provider_template_views_expose_the_builtin_snapshot() {
    let config = GatewayConfig::default();
    let views = provider_template_views(&config).expect("built-in templates must resolve");
    assert_eq!(views.len(), 8, "all eight built-in templates must be returned");

    let commandcode = views
        .iter()
        .find(|view| view.template.id == "commandcode-max")
        .expect("the commandcode-max view must exist");
    let go = views
        .iter()
        .find(|view| view.template.id == "opencode-go")
        .expect("the opencode-go view must exist");
    let zen_free = views
        .iter()
        .find(|view| view.template.id == "opencode-zen-free")
        .expect("the opencode-zen-free view must exist");

    for view in [commandcode, go] {
        assert!(view.from_snapshot, "an unsynced template reports the snapshot");
        assert_eq!(view.synced_at, None, "a snapshot view has no sync timestamp");
        assert_eq!(
            view.template.models_url.as_deref(),
            Some(view.template.source.as_str()),
            "the snapshot source must equal its model-list URL"
        );
    }
    assert!(
        commandcode.template.models.is_empty(),
        "the CommandCode snapshot ships no models"
    );

    assert!(zen_free.from_snapshot, "an unsynced template reports the snapshot");
    assert_eq!(zen_free.synced_at, None, "a snapshot view has no sync timestamp");
    assert_eq!(
        zen_free.template.transport_strategy,
        TransportStrategy::OpencodeZenSidecar,
        "the zen-free view exposes the sidecar transport"
    );
}

/// AC-002 / REQ-001: a template model serializes its upstream name, the
/// always-present enabled flag and the always-present currency; a model
/// persisted without either flag reads as enabled and USD, and no price field
/// ever appears.
#[test]
fn template_model_serializes_the_reduced_shape_and_defaults_enabled() {
    let model = ProviderTemplateModel {
        upstream_model: "m".to_string(),
        display_name: None,
        protocol: None,
        enabled: false,
        ..ProviderTemplateModel::default()
    };
    let value = serde_json::to_value(&model).expect("serialize model");
    let object = value.as_object().expect("a model serializes as an object");
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["currency", "enabled", "upstream_model"],
        "the model shape must carry only the upstream name, enabled flag and currency"
    );
    assert_eq!(object["enabled"], json!(false), "enabled is always serialized");
    assert_eq!(object["currency"], json!("USD"), "currency is always serialized");

    for removed in [
        "input",
        "cache_read",
        "cache_write",
        "output",
        "off_peaks",
        "reasoning_efforts",
    ] {
        assert!(
            !object.contains_key(removed),
            "the model shape must not carry the removed field {removed}"
        );
    }

    let defaulted: ProviderTemplateModel =
        serde_json::from_value(json!({"upstream_model": "m"})).expect("a model without enabled loads");
    assert!(defaulted.enabled, "a model without the flag reads as enabled");
    assert_eq!(defaulted.currency, Currency::Usd, "a model without currency reads as USD");

    let explicit: ProviderTemplateModel = serde_json::from_value(json!({
        "upstream_model": "m",
        "display_name": "M",
        "protocol": "responses",
        "enabled": false
    }))
    .expect("an explicit model must deserialize");
    assert_eq!(explicit.display_name.as_deref(), Some("M"));
    assert_eq!(explicit.protocol, Some(UpstreamProtocol::Responses));
    assert!(!explicit.enabled);
    assert_eq!(explicit.currency, Currency::Usd);
}

/// Snapshot parsing carries an explicit model currency and defaults a missing
/// one to USD.
#[test]
fn parse_template_snapshot_reads_currency_defaulting_to_usd() {
    let json = json!([{
        "id": "t",
        "models": [
            {"upstream_model": "m-default"},
            {"upstream_model": "m-cny", "currency": "CNY"}
        ]
    }])
    .to_string();
    let templates = parse_template_snapshot(&json).expect("snapshot must parse");
    assert_eq!(templates[0].models[0].currency, Currency::Usd);
    assert_eq!(templates[0].models[1].currency, Currency::Cny);
}

/// REQ-001: a template no longer serializes `snapshot_version`, while older
/// persisted documents that still carry it keep parsing.
#[test]
fn provider_template_omits_snapshot_version_and_ignores_it_on_read() {
    let template = template_with_models(
        "t",
        Some("https://example.com/v1/models"),
        UpstreamProtocol::ChatCompletions,
        vec![],
    );
    let value = serde_json::to_value(&template).expect("serialize template");
    assert!(
        value.get("snapshot_version").is_none(),
        "snapshot_version must be removed from the template shape"
    );

    let legacy: ProviderTemplate = serde_json::from_value(json!({
        "id": "t",
        "name": "T",
        "base_url": "https://example.com/v1",
        "snapshot_version": "v1",
        "models": []
    }))
    .expect("a document carrying the removed snapshot_version must still parse");
    assert_eq!(legacy.id, "t");
    assert!(legacy.models.is_empty());
}

// ---------------------------------------------------------------------------
// Snapshot parsing (REQ-001)
// ---------------------------------------------------------------------------

/// REQ-001 / AC-006: the snapshot parser keeps the reduced model shape, drops
/// empty identifiers and unknown protocols, keeps the first duplicate and reads
/// an absent enabled flag as enabled.
#[test]
fn parse_template_snapshot_drops_invalid_models_and_keeps_first_duplicate() {
    let raw = json!([
        {
            "id": "t",
            "name": "T",
            "base_url": "https://example.com/v1",
            "models": [
                {"upstream_model": "", "protocol": "chat_completions"},
                {"upstream_model": "m-unknown", "protocol": "messages"},
                {"upstream_model": "m", "display_name": "First", "enabled": false},
                {"upstream_model": "m", "display_name": "Second"},
                {"upstream_model": "m-ok", "protocol": "responses"}
            ]
        }
    ])
    .to_string();

    let templates = parse_template_snapshot(&raw).expect("invalid models must be non-fatal");
    assert_eq!(templates.len(), 1);
    let ids: Vec<&str> = templates[0]
        .models
        .iter()
        .map(|model| model.upstream_model.as_str())
        .collect();
    assert_eq!(ids, vec!["m", "m-ok"], "only valid, deduplicated models remain");

    let first = &templates[0].models[0];
    assert_eq!(first.display_name.as_deref(), Some("First"), "the first duplicate wins");
    assert!(!first.enabled, "an explicit enabled flag must be parsed");
    assert_eq!(
        templates[0].models[1].protocol,
        Some(UpstreamProtocol::Responses)
    );
    assert!(
        templates[0].models[1].enabled,
        "an absent enabled flag defaults to true"
    );
}

/// AC-001 / REQ-001: a persisted template default and an individual template
/// model both accept the `anthropic_messages` protocol; a model without its own
/// protocol keeps inheriting the template default.
#[test]
fn parse_template_snapshot_accepts_anthropic_messages_protocols() {
    let raw = json!([
        {
            "id": "tpl-anthropic",
            "name": "Anthropic",
            "base_url": "https://anthropic.example/v1",
            "protocol": "anthropic_messages",
            "models": [
                {"upstream_model": "claude-sonnet-5-5", "protocol": "anthropic_messages", "enabled": true},
                {"upstream_model": "claude-inherit", "enabled": true}
            ]
        }
    ])
    .to_string();

    let templates = parse_template_snapshot(&raw).expect("the native template must parse");
    assert_eq!(
        serde_json::to_value(templates[0].protocol).expect("serialize the template protocol"),
        json!("anthropic_messages"),
        "the template default protocol must accept `anthropic_messages`"
    );

    let model = templates[0]
        .models
        .iter()
        .find(|model| model.upstream_model == "claude-sonnet-5-5")
        .expect("a model declaring `anthropic_messages` must be preserved");
    assert_eq!(
        serde_json::to_value(model.protocol).expect("serialize the model protocol"),
        json!("anthropic_messages"),
        "an individual template model must accept `anthropic_messages`"
    );

    let inherit = templates[0]
        .models
        .iter()
        .find(|model| model.upstream_model == "claude-inherit")
        .expect("the inheriting model must be preserved");
    assert_eq!(
        inherit.protocol, None,
        "a model without its own protocol must keep inheriting the template default"
    );
}

/// Compatibility / REQ-001: a persisted snapshot carrying the removed price,
/// off-peak, reasoning-effort and snapshot-version fields parses with those
/// fields ignored and the reduced model shape intact.
#[test]
fn parse_template_snapshot_ignores_removed_legacy_fields() {
    let raw = json!([
        {
            "id": "t",
            "name": "T",
            "base_url": "https://example.com/v1",
            "snapshot_version": "v9",
            "models": [
                {
                    "upstream_model": "m",
                    "display_name": "M",
                    "protocol": "chat_completions",
                    "enabled": false,
                    "input": 1.0,
                    "cache_read": 0.5,
                    "cache_write": 0.25,
                    "output": 2.0,
                    "off_peaks": [{"start_time": "00:00", "end_time": "09:00"}],
                    "reasoning_efforts": ["low", "high"]
                }
            ]
        }
    ])
    .to_string();

    let templates = parse_template_snapshot(&raw).expect("legacy fields must be ignored");
    let model = &templates[0].models[0];
    assert_eq!(model.upstream_model, "m");
    assert_eq!(model.display_name.as_deref(), Some("M"));
    assert_eq!(model.protocol, Some(UpstreamProtocol::ChatCompletions));
    assert!(!model.enabled);
}

/// Snapshot boundary: an empty or duplicate template id rejects the document
/// with a readable error.
#[test]
fn parse_template_snapshot_rejects_empty_or_duplicate_template_ids() {
    let empty_id = json!([
        { "id": "", "name": "T", "base_url": "https://example.com/v1", "models": [] }
    ])
    .to_string();
    let error =
        parse_template_snapshot(&empty_id).expect_err("an empty template id must be rejected");
    assert!(
        !error.trim().is_empty(),
        "rejecting an empty id must report a readable message"
    );

    let duplicate = json!([
        { "id": "t", "name": "A", "base_url": "https://a.example.com", "models": [] },
        { "id": "t", "name": "B", "base_url": "https://b.example.com", "models": [] }
    ])
    .to_string();
    let error =
        parse_template_snapshot(&duplicate).expect_err("a duplicate template id must be rejected");
    assert!(
        !error.trim().is_empty(),
        "rejecting a duplicate id must report a readable message"
    );
}

/// Snapshot boundary: an unknown template id reports the id in an actionable
/// error while both known ids resolve.
#[test]
fn find_builtin_template_unknown_id_reports_error() {
    let error = find_builtin_template("no-such-template-xyz")
        .expect_err("an unknown template id must be an error");
    assert!(
        error.contains("no-such-template-xyz"),
        "the error must name the requested id: {error}"
    );

    let opencode = find_builtin_template("opencode-go").expect("opencode-go must resolve");
    assert_eq!(opencode.id, "opencode-go");
    let commandcode = find_builtin_template("commandcode-max").expect("commandcode-max must resolve");
    assert_eq!(commandcode.id, "commandcode-max");
    assert!(
        find_builtin_template("commandcode").is_err(),
        "the legacy commandcode id must no longer resolve"
    );
}

/// Compatibility: an old `ai_gateway.json` without any new field deserializes
/// with serde defaults and survives a serialization round trip unchanged.
#[test]
fn legacy_gateway_config_without_new_fields_deserializes() {
    let legacy = json!({
        "enabled": true,
        "port": 17688,
        "providers": [{
            "id": "p1",
            "name": "Provider One",
            "base_url": "https://api.example.com/v1",
            "api_key": "sk-test",
            "default_model": "remote-default",
            "protocol": "chat_completions",
            "mappings": [{
                "local_model": "local-a",
                "upstream_model": "remote-a"
            }]
        }],
        "keys": [{
            "id": "k1",
            "label": "k1",
            "value": "local-key",
            "enabled": true,
            "created_at": 1
        }],
        "default_key_id": "k1",
        "terminal_syncs": [],
        "usage_retention_days": 30,
        "model_prices": [{
            "upstream_model": "remote-a",
            "input": 1.0,
            "cache_read": 2.0,
            "cache_write": 3.0,
            "output": 4.0
        }]
    });

    let config: GatewayConfig =
        serde_json::from_value(legacy).expect("a legacy config must deserialize");
    assert!(
        config.provider_templates.is_empty(),
        "provider_templates must default to empty"
    );
    let provider = &config.providers[0];
    assert_eq!(provider.template_id, None);
    assert!(provider.ignored_models.is_empty());
    assert!(provider.mappings[0].reasoning_efforts.is_empty());

    let encoded = serde_json::to_value(&config).expect("encode config");
    let decoded: GatewayConfig = serde_json::from_value(encoded).expect("round trip config");
    assert!(decoded.enabled);
    assert_eq!(decoded.port, 17688);
    assert_eq!(decoded.providers[0].id, "p1");
    assert_eq!(decoded.providers[0].mappings[0].local_model, "local-a");
    assert_eq!(decoded.providers[0].mappings[0].upstream_model, "remote-a");
    assert_eq!(decoded.default_key_id.as_deref(), Some("k1"));
    assert_eq!(decoded.usage_retention_days, 30);
    assert_eq!(decoded.model_prices.len(), 1);
    assert_eq!(decoded.model_prices[0].input, 1.0);
}

/// Compatibility / REQ-001: an older persisted template state whose models
/// still carry prices, off-peak windows, reasoning efforts and a snapshot
/// version loads with those fields ignored while the identifiers, display
/// names, protocols and enabled flags keep working.
#[test]
fn legacy_persisted_template_with_priced_models_still_loads() {
    let legacy = json!({
        "enabled": false,
        "port": 17688,
        "providers": [],
        "keys": [],
        "provider_templates": [{
            "template_id": "opencode-zen",
            "synced_at": 42,
            "source": "https://models.dev/api.json",
            "template": {
                "id": "opencode-zen",
                "name": "OpenCode Zen",
                "base_url": "https://opencode.ai/zen/v1",
                "protocol": "chat_completions",
                "snapshot_version": "v3",
                "models": [{
                    "upstream_model": "legacy-model",
                    "display_name": "Legacy Model",
                    "protocol": "responses",
                    "input": 1.0,
                    "cache_read": 0.1,
                    "cache_write": 0.0,
                    "output": 2.0,
                    "off_peaks": [],
                    "reasoning_efforts": ["low"]
                }]
            }
        }]
    });

    let config: GatewayConfig =
        serde_json::from_value(legacy).expect("a legacy template state must load");
    let state = config
        .provider_templates
        .iter()
        .find(|state| state.template_id == "opencode-zen")
        .expect("the legacy template state must be present");
    let template = state.template.as_ref().expect("the legacy template must be present");
    assert_eq!(template.models.len(), 1);
    let model = &template.models[0];
    assert_eq!(model.upstream_model, "legacy-model");
    assert_eq!(model.display_name.as_deref(), Some("Legacy Model"));
    assert_eq!(model.protocol, Some(UpstreamProtocol::Responses));
    assert!(model.enabled, "a legacy model without the flag reads as enabled");

    let encoded = serde_json::to_value(&config).expect("encode config");
    assert!(
        encoded["provider_templates"][0]["template"]
            .get("snapshot_version")
            .is_none(),
        "the removed snapshot_version must not be re-serialized"
    );
}

/// Snapshot boundary: `models_url` is parsed and preserved.
#[test]
fn test_models_url_is_parsed_and_preserved() {
    let raw = json!([
        {
            "id": "tpl-with-url",
            "name": "Template with models URL",
            "base_url": "https://api.test.com/v1",
            "models_url": "https://api.test.com/v1/models",
            "models": []
        }
    ])
    .to_string();
    let templates = parse_template_snapshot(&raw).expect("should parse");
    assert_eq!(templates.len(), 1);
    assert_eq!(
        templates[0].models_url.as_deref(),
        Some("https://api.test.com/v1/models")
    );
}

// ---------------------------------------------------------------------------
// Manual model-list sync (REQ-004, REQ-005, AC-004, AC-005, AC-006, AC-013)
// ---------------------------------------------------------------------------

/// REQ-004 / AC-004: the sync fetches the template's own `models_url`, replaces
/// the template list wholesale, keeps an unlabeled entry's protocol at `None`
/// so it inherits the template protocol, and records the sync time while the
/// persisted state is replaced.
#[test]
fn sync_fetches_the_configured_models_url_and_replaces_the_template_list() {
    let mut config = seeded_config(
        UpstreamProtocol::ChatCompletions,
        vec![template_model("retired", Some("Retired"), None, true)],
    );
    let seen_url: RefCell<Option<String>> = RefCell::new(None);
    let body = json!({"data": [{"id": "model-a", "name": "Model A"}]}).to_string();

    let view: ProviderTemplateView = apply_template_sync_with(
        &mut config,
        "t",
        |template| {
            *seen_url.borrow_mut() = template.models_url.clone();
            Ok(body.clone())
        },
        |_next| Ok(()),
    )
    .expect("a well-formed source must sync");

    assert_eq!(
        seen_url.into_inner().as_deref(),
        Some(SYNC_URL),
        "the fetch seam must receive the configured models_url"
    );
    assert_eq!(view.template.models.len(), 1, "the list is replaced wholesale");
    let model = &view.template.models[0];
    assert_eq!(model.upstream_model, "model-a");
    assert_eq!(model.display_name.as_deref(), Some("Model A"));
    assert_eq!(model.protocol, None, "an unlabeled entry inherits the template protocol");
    assert!(model.enabled);
    assert!(view.synced_at.is_some(), "a synced view records the sync time");
    assert!(!view.from_snapshot, "a synced view is not a snapshot fallback");
    assert!(
        view.template
            .models
            .iter()
            .all(|model| model.upstream_model != "retired"),
        "a model the endpoint no longer returns is dropped"
    );

    let state = config
        .provider_templates
        .iter()
        .find(|state| state.template_id == "t")
        .expect("a successful sync must persist the template state");
    assert_eq!(
        state.template.as_ref().expect("the persisted template"),
        &view.template
    );
    assert_eq!(state.synced_at, view.synced_at);
}

/// REQ-004: the sync accepts a `data` array, a `models` array (an object
/// without `id` may use `name` as its identifier), a root array and string
/// entries.
#[test]
fn sync_accepts_data_models_root_and_string_shapes() {
    let data_shape = sync_models(json!({"data": [{"id": "a", "name": "A"}]}));
    assert_eq!(data_shape.len(), 1);
    assert_eq!(data_shape[0].upstream_model, "a");
    assert_eq!(data_shape[0].display_name.as_deref(), Some("A"));

    let models_shape = sync_models(json!({"models": [{"id": "b", "name": "B"}, {"name": "c"}]}));
    let ids: Vec<&str> = models_shape
        .iter()
        .map(|model| model.upstream_model.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["b", "c"],
        "a models entry without id uses name as its identifier"
    );
    assert_eq!(models_shape[0].display_name.as_deref(), Some("B"));
    assert_eq!(models_shape[1].display_name.as_deref(), Some("c"));

    let root_shape = sync_models(json!([{"id": "d"}, "e"]));
    let ids: Vec<&str> = root_shape
        .iter()
        .map(|model| model.upstream_model.as_str())
        .collect();
    assert_eq!(ids, vec!["d", "e"]);

    let string_shape = sync_models(json!({"data": ["f", "g"]}));
    let ids: Vec<&str> = string_shape
        .iter()
        .map(|model| model.upstream_model.as_str())
        .collect();
    assert_eq!(ids, vec!["f", "g"]);
}

/// Source-imported pricing is USD per million tokens: an entry that provides
/// pricing overrides the previous model's currency to USD (the numbers are
/// taken verbatim), while an entry with no pricing preserves the previous
/// model's currency and rates.
#[test]
fn sync_source_pricing_overrides_previous_currency_to_usd_and_absence_preserves_it() {
    let mut priced_previous = template_model("priced-model", Some("Priced Model"), None, true);
    priced_previous.currency = Currency::Cny;
    priced_previous.input = 1.0;
    priced_previous.output = 2.0;
    let mut fallback_previous =
        template_model("fallback-model", Some("Fallback Model"), None, true);
    fallback_previous.currency = Currency::Cny;
    fallback_previous.input = 3.0;
    fallback_previous.output = 4.0;
    let mut string_previous = template_model("string-model", Some("String Model"), None, true);
    string_previous.currency = Currency::Cny;
    string_previous.input = 5.0;
    string_previous.output = 6.0;
    let mut config = seeded_config(
        UpstreamProtocol::ChatCompletions,
        vec![priced_previous, fallback_previous, string_previous],
    );
    let body = json!({
        "data": [
            {
                "id": "priced-model",
                "name": "Priced Model",
                "pricing": {"inputCost": 5.0, "outputCost": 10.0}
            },
            {"id": "fallback-model", "name": "Fallback Model"},
            "string-model"
        ]
    })
    .to_string();
    let view = apply_template_sync_with(&mut config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
        .expect("the pricing payload must parse");

    let priced = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "priced-model")
        .expect("priced model");
    assert_eq!(priced.currency, Currency::Usd, "source pricing is USD");
    assert_eq!(priced.input, 5.0);
    assert_eq!(priced.output, 10.0);
    let fallback = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "fallback-model")
        .expect("fallback model");
    assert_eq!(
        fallback.currency,
        Currency::Cny,
        "a source entry without pricing preserves the previous currency"
    );
    assert_eq!(fallback.input, 3.0);
    assert_eq!(fallback.output, 4.0);
    let string_model = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "string-model")
        .expect("string model");
    assert_eq!(
        string_model.currency,
        Currency::Cny,
        "a bare string entry carries no pricing and preserves the previous currency"
    );
    assert_eq!(string_model.input, 5.0);
    assert_eq!(string_model.output, 6.0);
}

/// AC-001 / AC-002 / REQ-001: `supported_endpoints` decides the protocol with
/// the Responses, then Chat Completions, then Messages preference; declaring
/// both `/responses` and `/chat/completions` therefore selects Responses.
/// `/messages` and `/v1/messages` are both recognized Messages declarations, an
/// entry without endpoint information is kept with no protocol (inheriting the
/// template protocol), and an entry declaring only unknown endpoints is
/// dropped.
#[test]
fn sync_derives_protocol_from_supported_endpoints_with_responses_then_chat_then_messages() {
    let mut config = seeded_config(UpstreamProtocol::ChatCompletions, vec![]);
    let body = json!({
        "data": [
            {"id": "responses-over-chat", "supported_endpoints": ["/chat/completions", "/responses"]},
            {"id": "chat-only", "supported_endpoints": ["/chat/completions"]},
            {"id": "responses-only", "supported_endpoints": ["/responses"]},
            {"id": "messages-only", "supported_endpoints": ["/messages"]},
            {"id": "v1-messages-only", "supported_endpoints": ["/v1/messages"]},
            {"id": "unlabeled"},
            {"id": "non-array", "supported_endpoints": "/chat/completions"},
            {"id": "unknown-only", "supported_endpoints": ["/completions"]},
            {"id": "gpt-5.6-luna", "supported_endpoints": ["/chat/completions", "/responses"]},
            {"id": "gpt-5.6-sol", "supported_endpoints": ["/chat/completions", "/responses"]}
        ]
    })
    .to_string();

    let view = apply_template_sync_with(&mut config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
        .expect("the payload must parse");
    let find = |id: &str| {
        view.template
            .models
            .iter()
            .find(|model| model.upstream_model == id)
    };
    let protocol = |id: &str| {
        serde_json::to_value(
            find(id)
                .unwrap_or_else(|| panic!("the model {id} must be present"))
                .protocol,
        )
        .expect("serialize the derived protocol")
    };

    assert_eq!(
        protocol("responses-over-chat"),
        json!("responses"),
        "Responses wins when both Responses and Chat Completions are declared"
    );
    assert_eq!(
        protocol("chat-only"),
        json!("chat_completions"),
        "a Chat Completions only declaration selects Chat Completions"
    );
    assert_eq!(
        protocol("responses-only"),
        json!("responses"),
        "a Responses only declaration selects Responses"
    );
    assert_eq!(
        protocol("messages-only"),
        json!("anthropic_messages"),
        "a `/messages` declaration is a recognized native protocol"
    );
    assert_eq!(
        protocol("v1-messages-only"),
        json!("anthropic_messages"),
        "a `/v1/messages` declaration is a recognized native protocol"
    );
    assert_eq!(find("unlabeled").expect("unlabeled").protocol, None);
    assert_eq!(
        find("non-array").expect("non-array").protocol,
        None,
        "a non-array endpoints field counts as no endpoint information"
    );
    assert!(
        find("unknown-only").is_none(),
        "an entry declaring only unknown endpoints is dropped"
    );
    assert_eq!(
        protocol("gpt-5.6-luna"),
        json!("responses"),
        "the reported gpt-5.6-luna regression selects Responses over Chat Completions"
    );
    assert_eq!(
        protocol("gpt-5.6-sol"),
        json!("responses"),
        "the reported gpt-5.6-sol regression selects Responses over Chat Completions"
    );
}

/// AC-004 / AC-013 / REQ-004: an identically named model takes the source's
/// display name and derived protocol, keeps its local enabled flag and its
/// omitted local values, and duplicate source entries keep the first.
#[test]
fn sync_merges_identically_named_models_with_source_wins_and_local_enabled() {
    let mut config = seeded_config(
        UpstreamProtocol::ChatCompletions,
        vec![
            template_model("a", Some("Local A"), Some(UpstreamProtocol::Responses), false),
            template_model("c", Some("Local C"), Some(UpstreamProtocol::Responses), true),
            template_model("retired", Some("Retired"), None, true),
        ],
    );
    let body = json!({
        "data": [
            {"id": "a", "name": "Source A", "supported_endpoints": ["/chat/completions"]},
            {"id": "a", "name": "Duplicate A"},
            {"id": "c"},
            {"id": "b", "name": "Source B"}
        ]
    })
    .to_string();

    let view = apply_template_sync_with(&mut config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
        .expect("the sync must merge the source");
    let find = |id: &str| {
        view.template
            .models
            .iter()
            .find(|model| model.upstream_model == id)
            .unwrap_or_else(|| panic!("the model {id} must be present"))
    };

    let a = find("a");
    assert_eq!(a.display_name.as_deref(), Some("Source A"), "the source display name wins");
    assert_eq!(
        a.protocol,
        Some(UpstreamProtocol::ChatCompletions),
        "the derived protocol wins"
    );
    assert!(!a.enabled, "the local enabled flag always survives");
    assert_eq!(
        view.template
            .models
            .iter()
            .filter(|model| model.upstream_model == "a")
            .count(),
        1,
        "duplicate source entries keep the first"
    );

    let c = find("c");
    assert_eq!(
        c.display_name.as_deref(),
        Some("Local C"),
        "an omitted source name keeps the local value"
    );
    assert_eq!(
        c.protocol,
        Some(UpstreamProtocol::Responses),
        "omitted endpoint information keeps the local protocol"
    );

    let b = find("b");
    assert!(b.enabled, "a new model starts enabled");
    assert_eq!(b.protocol, None);

    assert!(
        view.template
            .models
            .iter()
            .all(|model| model.upstream_model != "retired"),
        "a model the source no longer returns is dropped"
    );
}

/// AC-005 boundary / REQ-004: a template without a usable model-list URL fails
/// with an actionable error naming the URL context, never calls persist and
/// leaves the configuration unchanged.
#[test]
fn sync_without_models_url_reports_error_and_writes_nothing() {
    for models_url in [None, Some("   ")] {
        let mut config = GatewayConfig::default();
        seed_template(
            &mut config,
            template_with_models(
                "tpl-no-url",
                models_url,
                UpstreamProtocol::ChatCompletions,
                vec![],
            ),
        );
        let before = serde_json::to_value(&config).expect("encode before");
        let calls = Cell::new(0usize);

        let error = apply_template_sync_with(
            &mut config,
            "tpl-no-url",
            |_template| Ok("{}".to_string()),
            |_next| {
                calls.set(calls.get() + 1);
                Ok(())
            },
        )
        .expect_err("a missing model-list URL must be an error");

        assert!(
            error.to_lowercase().contains("url"),
            "the error must name the URL context: {error}"
        );
        assert_eq!(calls.get(), 0, "the persist seam must not run");
        assert_eq!(
            before,
            serde_json::to_value(&config).expect("encode after"),
            "a missing URL must write nothing"
        );
    }
}

fn assert_sync_fatal_keeps_config(body: Result<&str, &str>, url: &str, reason_fragment: &str) {
    let mut config = seeded_config(
        UpstreamProtocol::ChatCompletions,
        vec![template_model("existing", Some("Existing"), None, true)],
    );
    let before = serde_json::to_value(&config).expect("encode before");
    let calls = Cell::new(0usize);

    let error = apply_template_sync_with(
        &mut config,
        "t",
        |_template| match body {
            Ok(text) => Ok(text.to_string()),
            Err(reason) => Err(reason.to_string()),
        },
        |_next| {
            calls.set(calls.get() + 1);
            Ok(())
        },
    )
    .expect_err("a fatal source must fail the sync");

    assert!(
        error.contains(url),
        "the error must name the URL {url}: {error}"
    );
    assert!(
        error.to_lowercase().contains(reason_fragment),
        "the error must name the reason ({reason_fragment}): {error}"
    );
    assert_eq!(calls.get(), 0, "a fatal sync must not persist");
    assert_eq!(
        before,
        serde_json::to_value(&config).expect("encode after"),
        "a fatal sync must write nothing"
    );
}

/// AC-005 / REQ-004: each fatal source — a fetch error, non-JSON, a missing
/// model array, an entry without an identifier, an empty array and a set whose
/// entries are all filtered out — fails with an error naming the URL and the
/// reason, never persists and leaves the configuration untouched.
#[test]
fn sync_fatal_failures_name_the_url_and_write_nothing() {
    assert_sync_fatal_keeps_config(Err("connection refused"), SYNC_URL, "connection refused");
    assert_sync_fatal_keeps_config(Ok("this is not json"), SYNC_URL, "json");
    assert_sync_fatal_keeps_config(Ok(r#"{"meta": true}"#), SYNC_URL, "model");
    assert_sync_fatal_keeps_config(
        Ok(r#"{"data": [{"name": "no id"}]}"#),
        SYNC_URL,
        "identif",
    );
    // A blank string entry carries no identifier, so a mixed list must be fatal
    // rather than silently dropping it.
    assert_sync_fatal_keeps_config(
        Ok(r#"{"data": ["", {"id": "valid-model"}]}"#),
        SYNC_URL,
        "identif",
    );
    assert_sync_fatal_keeps_config(
        Ok(r#"{"data": ["   ", {"id": "valid-model"}]}"#),
        SYNC_URL,
        "identif",
    );
    assert_sync_fatal_keeps_config(Ok(r#"{"data": []}"#), SYNC_URL, "empty");
    assert_sync_fatal_keeps_config(
        Ok(r#"{"data": [{"id": "only-unknown", "supported_endpoints": ["/completions"]}]}"#),
        SYNC_URL,
        "empty",
    );
}

/// REQ-005 / AC-005: a persistence failure aborts the entire sync, leaving the
/// template state, every derived provider and every price row untouched.
#[test]
fn sync_persist_failure_leaves_the_config_unchanged() {
    let mut config = seeded_config(UpstreamProtocol::ChatCompletions, vec![]);
    let mut provider = bound_provider("p", "t");
    provider.mappings = vec![model_mapping("existing")];
    config.providers.push(provider);
    let before = serde_json::to_value(&config).expect("encode before");

    let error = apply_template_sync_with(
        &mut config,
        "t",
        |_template| Ok(json!({"data": [{"id": "new-model"}]}).to_string()),
        |_next| Err("disk full".to_string()),
    )
    .expect_err("a failed persist must fail the sync");

    assert!(error.contains("disk full"), "the reason must surface: {error}");
    assert_eq!(
        before,
        serde_json::to_value(&config).expect("encode after"),
        "a failed persistence must leave the config untouched"
    );
    assert!(
        config
            .providers
            .iter()
            .all(|provider| find_mapping(provider, "new-model").is_none()),
        "no derived provider may be partially updated"
    );
}

/// Snapshot boundary: an unknown template id fails with the id in the message
/// and writes nothing.
#[test]
fn sync_unknown_template_id_reports_actionable_error() {
    let mut config = GatewayConfig::default();
    let before = serde_json::to_value(&config).expect("encode before");
    let error = apply_template_sync_with(
        &mut config,
        "no-such-template-xyz",
        |_template| Ok("{}".to_string()),
        |_next| Ok(()),
    )
    .expect_err("an unknown template id must be an error");
    assert!(
        error.contains("no-such-template-xyz"),
        "the error must name the unknown id: {error}"
    );
    assert_eq!(
        before,
        serde_json::to_value(&config).expect("encode after"),
        "an unknown id must write nothing"
    );
}

/// REQ-001 / REQ-002 / REQ-003 / REQ-005 / AC-001 / AC-005: a successful sync
/// adds enabled mappings for newly available enabled models only, skips ignored
/// and disabled models, updates an untouched display name, deletes the retired
/// model's mapping and provider-scoped price row while recording the model in
/// the ignored set, preserves a locally disabled mapping and a locally rewritten
/// protocol, and leaves an unrelated manual provider alone.
#[test]
fn sync_propagates_enabled_models_and_removes_retired_rows_and_prices() {
    let previous = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![
            template_model("a", Some("Local A"), Some(UpstreamProtocol::Responses), true),
            template_model("c", Some("Local C"), None, true),
            template_model("d", Some("Disabled D"), None, false),
            template_model("e", Some("Local E"), None, true),
            template_model("retired", Some("Retired"), None, true),
        ],
    );
    let mut config = GatewayConfig::default();
    config.provider_templates.push(ProviderTemplateState {
        template_id: "t".to_string(),
        template: Some(previous.clone()),
        synced_at: Some(1),
        source: Some(SYNC_URL.to_string()),
    });

    let mut provider = bound_provider("p", "t");
    let mapping_a = mapping_for(
        previous
            .models
            .iter()
            .find(|model| model.upstream_model == "a")
            .expect("model a"),
        &previous,
    );
    // A locally rewritten protocol must survive even when it differs from the
    // previous template-derived protocol.
    let mut mapping_c = mapping_for(
        previous
            .models
            .iter()
            .find(|model| model.upstream_model == "c")
            .expect("model c"),
        &previous,
    );
    mapping_c.protocol = Some(UpstreamProtocol::Responses);
    // A locally disabled mapping must stay disabled across a sync.
    let mut mapping_e = mapping_for(
        previous
            .models
            .iter()
            .find(|model| model.upstream_model == "e")
            .expect("model e"),
        &previous,
    );
    mapping_e.enabled = false;
    let retired_mapping = model_mapping("retired");
    provider.mappings = vec![
        mapping_a,
        mapping_c,
        mapping_e,
        retired_mapping.clone(),
    ];
    provider.ignored_models = vec!["ignored".to_string()];
    config.providers.push(provider);

    let mut manual = GatewayUpstreamProvider::default();
    manual.id = "manual".to_string();
    manual.name = "Manual".to_string();
    manual.base_url = "https://manual.example.com/v1".to_string();
    manual.mappings = vec![model_mapping("m")];
    config.providers.push(manual);
    let manual_before = serde_json::to_value(&config.providers[1]).expect("encode manual");

    // A provider bound to another template, with hand-edited metadata, must not change.
    let mut other = bound_provider("p2", "other-template");
    other.name = "Edited P2".to_string();
    other.base_url = "https://edited.example.com/v1".to_string();
    other.protocol = UpstreamProtocol::Responses;
    other.mappings = vec![model_mapping("manual-model")];
    config.providers.push(other);
    let other_before = serde_json::to_value(&config.providers[2]).expect("encode other");

    config.model_prices = vec![
        price_row("p", "a"),
        price_row("p", "retired"),
    ];

    let body = json!({
        "data": [
            {"id": "a", "name": "Source A", "supported_endpoints": ["/chat/completions"]},
            {"id": "c", "name": "Source C", "supported_endpoints": ["/chat/completions"]},
            {"id": "d", "name": "Disabled D"},
            {"id": "e", "name": "Source E", "supported_endpoints": ["/chat/completions"]},
            {"id": "b", "name": "Source B", "supported_endpoints": ["/chat/completions"]},
            {"id": "u", "name": "Unlabeled"},
            {"id": "ignored", "name": "Ignored"}
        ]
    })
    .to_string();

    apply_template_sync_with(&mut config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
        .expect("the sync must propagate");

    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "p")
        .expect("the bound provider must exist");

    let b = find_mapping(provider, "b").expect("a new enabled model must be added");
    assert!(b.enabled);
    assert_eq!(b.local_model, "b");
    assert_eq!(b.upstream_model, "b");
    assert_eq!(b.display_name.as_deref(), Some("Source B"));
    assert_eq!(
        b.protocol, None,
        "a new mapping whose protocol matches the provider follows the provider"
    );

    let u = find_mapping(provider, "u").expect("an unlabeled new model must be added");
    assert_eq!(
        u.protocol, None,
        "an unlabeled model inherits the template protocol and follows the provider"
    );

    assert!(
        find_mapping(provider, "ignored").is_none(),
        "an ignored model must not be re-added"
    );
    assert!(
        find_mapping(provider, "d").is_none(),
        "a disabled template model must not be added"
    );
    assert!(
        find_mapping(provider, "retired").is_none(),
        "a removed model's mapping must be deleted"
    );
    assert_eq!(
        provider.ignored_models,
        vec!["ignored".to_string(), "retired".to_string()],
        "each removed model must be appended once to the ignored set in row order"
    );

    let a = find_mapping(provider, "a").expect("the existing mapping must remain");
    assert_eq!(
        a.display_name.as_deref(),
        Some("Source A"),
        "an untouched display name follows the source"
    );
    assert_eq!(
        a.protocol, None,
        "an untouched protocol matching the provider stays as follow-the-provider"
    );
    assert_eq!(a.local_model, "a", "the local model name is never touched");
    assert!(a.enabled, "a mapping's enabled flag is never touched");

    let c = find_mapping(provider, "c").expect("the existing mapping must remain");
    assert_eq!(
        c.protocol,
        Some(UpstreamProtocol::Responses),
        "a locally rewritten protocol must never be overwritten by the sync"
    );

    let e = find_mapping(provider, "e").expect("the existing mapping must remain");
    assert!(
        !e.enabled,
        "a locally disabled mapping must never be re-enabled by the sync"
    );
    assert_eq!(
        e.display_name.as_deref(),
        Some("Source E"),
        "the sync still refreshes the display name of a disabled mapping"
    );
    assert_eq!(
        e.protocol, None,
        "the sync still refreshes the protocol of a disabled mapping, following the provider when equal"
    );

    assert_eq!(
        serde_json::to_value(&config.providers[1]).expect("encode manual after"),
        manual_before,
        "a manual provider must not change"
    );
    assert_eq!(
        serde_json::to_value(&config.providers[2]).expect("encode other after"),
        other_before,
        "a provider bound to another template must not change"
    );
    assert!(
        find_price_row(&config, "p", "a").is_some(),
        "a kept model's price row must stay"
    );
    assert!(
        find_price_row(&config, "p", "retired").is_none(),
        "the removed model's price row must be deleted"
    );
}

/// REQ-001 / REQ-002 / REQ-003 / AC-001 / AC-003: a sync that drops a model
/// deletes the matching mapping on every provider bound to the template,
/// appends the removed model to the provider's ignored set once in mapping row
/// order, deletes that provider's price rows for the removed model (leaving a
/// kept model's row and another provider's row for the same model) and clears a
/// `default_model` that names a removed model. A model the previous template had
/// already disabled is removed exactly like an enabled one, and a surviving
/// mapping is byte-identical.
#[test]
fn sync_deletes_mappings_for_models_removed_by_the_sync() {
    let previous = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![
            template_model("A", Some("Local A"), None, true),
            template_model("M", Some("Local M"), Some(UpstreamProtocol::Responses), true),
            // The previous template had already disabled this model while the
            // provider mapping kept serving it; the removal deletes it too.
            template_model(
                "disabled-gone",
                Some("Local Disabled Gone"),
                Some(UpstreamProtocol::Responses),
                false,
            ),
        ],
    );
    let mut config = GatewayConfig::default();
    seed_template(&mut config, previous.clone());

    let mapping_a_before = mapping_for(&previous.models[0], &previous);
    let mapping_m_before = mapping_for(&previous.models[1], &previous);
    // The template entry is disabled, but the derived mapping is still enabled.
    let mut mapping_disabled_gone_before = mapping_for(&previous.models[2], &previous);
    mapping_disabled_gone_before.enabled = true;
    let mut provider = bound_provider("p", "t");
    provider.mappings = vec![
        mapping_a_before.clone(),
        mapping_m_before,
        mapping_disabled_gone_before,
    ];
    // A `default_model` naming the removed M must be cleared.
    provider.default_model = Some("M".to_string());
    config.providers.push(provider);
    config.model_prices = vec![
        price_row("p", "A"),
        price_row("p", "M"),
        // Another provider's row for the same model must survive.
        price_row("q", "M"),
    ];

    let body = json!({"data": [{"id": "A"}]}).to_string();
    let view = apply_template_sync_with(&mut config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
        .expect("the sync must succeed");

    let ids: Vec<&str> = view
        .template
        .models
        .iter()
        .map(|model| model.upstream_model.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["A"],
        "the removed model must leave the template list"
    );

    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "p")
        .expect("the bound provider must exist");

    let a = find_mapping(provider, "A").expect("the surviving mapping must stay");
    assert_eq!(a, &mapping_a_before, "a surviving mapping must not change");
    assert!(
        find_mapping(provider, "M").is_none(),
        "the removed model's mapping must be deleted"
    );
    assert!(
        find_mapping(provider, "disabled-gone").is_none(),
        "a retired mapping for a formerly template-disabled model must be deleted"
    );
    assert_eq!(
        provider.ignored_models,
        vec!["M".to_string(), "disabled-gone".to_string()],
        "each removed model must be appended exactly once in mapping row order"
    );
    assert_eq!(
        provider.default_model, None,
        "a default_model naming a removed model must be cleared"
    );

    assert!(
        find_price_row(&config, "p", "A").is_some(),
        "a kept model's price row must stay"
    );
    assert!(
        find_price_row(&config, "p", "M").is_none(),
        "the removed model's provider-scoped price row must be deleted"
    );
    assert!(
        find_price_row(&config, "q", "M").is_some(),
        "another provider's price row for the same model must stay"
    );
}

/// REQ-001 / REQ-002 / REQ-003 / AC-001 / AC-003: the `default_model` removal
/// comparison trims the stored value, so a padded value naming a removed model
/// is cleared while a padded value naming a kept model stays byte-identical.
#[test]
fn sync_clears_a_padded_default_model_only_when_it_names_a_removed_model() {
    let previous = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![
            template_model("A", Some("Local A"), None, true),
            template_model("M", Some("Local M"), Some(UpstreamProtocol::Responses), true),
        ],
    );
    let mut config = GatewayConfig::default();
    seed_template(&mut config, previous.clone());
    let mapping_a = mapping_for(&previous.models[0], &previous);
    let mapping_m = mapping_for(&previous.models[1], &previous);

    // This provider has a removal, and its padded default names that removed M.
    let mut padded_removed = bound_provider("p-removed", "t");
    padded_removed.mappings = vec![mapping_a.clone(), mapping_m.clone()];
    padded_removed.default_model = Some(" M ".to_string());
    config.providers.push(padded_removed);

    // This provider also has a removal, but its padded default names the kept A,
    // so the value must survive byte-identical.
    let mut padded_kept = bound_provider("p-kept", "t");
    padded_kept.mappings = vec![mapping_a, mapping_m];
    padded_kept.default_model = Some(" A ".to_string());
    config.providers.push(padded_kept);

    let body = json!({"data": [{"id": "A"}]}).to_string();
    apply_template_sync_with(&mut config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
        .expect("the sync must succeed");

    let padded_removed = config
        .providers
        .iter()
        .find(|provider| provider.id == "p-removed")
        .expect("the provider whose padded default names the removed model must exist");
    assert_eq!(
        padded_removed.default_model, None,
        "a padded default_model naming a removed model must be cleared"
    );

    let padded_kept = config
        .providers
        .iter()
        .find(|provider| provider.id == "p-kept")
        .expect("the provider whose padded default names the kept model must exist");
    assert_eq!(
        padded_kept.default_model.as_deref(),
        Some(" A "),
        "a padded default_model naming a kept model must stay byte-identical"
    );
}

/// REQ-001 / REQ-002 / REQ-003 / AC-001 / AC-003: a sync deletes the removed
/// model's mapping and provider-scoped price row on every provider bound to the
/// template and appends the removed model to each ignored set exactly once even
/// with a duplicate row, while a user-disabled still-listed mapping, a manual
/// mapping, an ignored model with no mapping, a manual provider, a provider
/// bound to another template, local keys and terminal-sync records stay
/// byte-for-byte unchanged; another provider's price row for the same model
/// survives and a kept model's `default_model` stays.
#[test]
fn sync_retirement_scope_excludes_manual_disabled_and_ignored_mappings() {
    let previous = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![
            template_model("A", Some("Local A"), None, true),
            template_model("M", Some("Local M"), None, true),
            // The previous template carried a model the provider ignores and has
            // no mapping for; the sync removes it without duplicating its record.
            template_model("ignored-only", Some("Ignored Only"), None, true),
        ],
    );
    let mut config = GatewayConfig::default();
    seed_template(&mut config, previous.clone());

    // An already-disabled mapping whose model still appears in the sync result.
    let mut mapping_a = mapping_for(&previous.models[0], &previous);
    mapping_a.enabled = false;
    // The mapping the sync must delete.
    let mapping_m = mapping_for(&previous.models[1], &previous);
    // A manual mapping whose model was never in the previous template.
    let mapping_manual = model_mapping("manual-only");
    // The ignored set as it stands before the sync; the sync removes the model
    // from the template but must not duplicate its ignored record.
    let ignored_before = vec!["ignored-only".to_string()];

    for id in ["p1", "p2"] {
        let mut provider = bound_provider(id, "t");
        provider.mappings = vec![
            mapping_a.clone(),
            mapping_m.clone(),
            mapping_manual.clone(),
        ];
        if id == "p2" {
            // A duplicate row for the same removed model must not duplicate the
            // ignored record or the notice list.
            provider.mappings.push(mapping_m.clone());
        }
        provider.ignored_models = ignored_before.clone();
        // A `default_model` naming the still-listed A must stay.
        provider.default_model = Some("A".to_string());
        config.providers.push(provider);
    }

    // A manual provider (no `template_id`) that even holds the removed model
    // must never be touched.
    let mut manual = GatewayUpstreamProvider::default();
    manual.id = "pm".to_string();
    manual.name = "Manual Provider".to_string();
    manual.base_url = "https://manual.example.com/v1".to_string();
    manual.mappings = vec![model_mapping("M")];
    config.providers.push(manual);

    // A provider bound to another template must never be touched.
    let mut other = bound_provider("po", "other-template");
    other.mappings = vec![model_mapping("M")];
    config.providers.push(other);

    config.keys.push(GatewayKey {
        id: "k1".to_string(),
        label: "Key 1".to_string(),
        value: "local-key".to_string(),
        enabled: true,
        created_at: 1,
    });
    config.terminal_syncs.push(TerminalSyncRecord {
        provider_id: "p1".to_string(),
        tool: "opencode".to_string(),
        synced_key_id: "k1".to_string(),
        synced_base_url: "http://127.0.0.1:17688/v1".to_string(),
        synced_at: 1,
    });

    // p1's removed-model row is deleted, while p1's kept-model row and another
    // provider's row for the same model survive.
    config.model_prices = vec![
        price_row("p1", "M"),
        price_row("p1", "A"),
        price_row("pm", "M"),
    ];

    let pm_index = config
        .providers
        .iter()
        .position(|provider| provider.id == "pm")
        .expect("the manual provider must exist");
    let po_index = config
        .providers
        .iter()
        .position(|provider| provider.id == "po")
        .expect("the other-template provider must exist");
    let pm_before = serde_json::to_value(&config.providers[pm_index]).expect("encode pm before");
    let po_before = serde_json::to_value(&config.providers[po_index]).expect("encode po before");
    let keys_before = serde_json::to_value(&config.keys).expect("encode keys before");
    let terminal_before =
        serde_json::to_value(&config.terminal_syncs).expect("encode terminal syncs before");

    let body = json!({"data": [{"id": "A"}]}).to_string();
    let (_view, notices) =
        apply_template_sync_with_notices(&mut config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
            .expect("the sync must succeed");

    assert_eq!(notices.len(), 2, "one notice per provider with a removal");
    assert_retirement_notice(&notices[0], "p1", "Test Template", &["M"]);
    assert_retirement_notice(&notices[1], "p2", "Test Template", &["M"]);

    for id in ["p1", "p2"] {
        let provider = config
            .providers
            .iter()
            .find(|provider| provider.id == id)
            .unwrap_or_else(|| panic!("provider {id} must exist"));

        assert!(
            find_mapping(provider, "M").is_none(),
            "provider {id}: a removed model's mapping must be deleted"
        );
        assert_eq!(
            provider.ignored_models,
            vec!["ignored-only".to_string(), "M".to_string()],
            "provider {id}: the removed model must be appended once after existing entries"
        );
        assert_eq!(
            provider
                .ignored_models
                .iter()
                .filter(|entry| entry.as_str() == "M")
                .count(),
            1,
            "provider {id}: a duplicate removed row must not duplicate the ignored record"
        );
        assert_eq!(
            find_mapping(provider, "A"),
            Some(&mapping_a),
            "provider {id}: an already-disabled still-listed mapping must stay unchanged"
        );
        assert_eq!(
            find_mapping(provider, "manual-only"),
            Some(&mapping_manual),
            "provider {id}: a manual mapping must stay unchanged"
        );
        assert!(
            find_mapping(provider, "ignored-only").is_none(),
            "provider {id}: an ignored model must stay mapping-free"
        );
        assert_eq!(
            provider.default_model.as_deref(),
            Some("A"),
            "provider {id}: a default_model naming a kept model must stay"
        );
    }

    assert!(
        find_price_row(&config, "p1", "M").is_none(),
        "the removed model's provider-scoped price row must be deleted"
    );
    assert!(
        find_price_row(&config, "p1", "A").is_some(),
        "a kept model's price row must stay"
    );
    assert!(
        find_price_row(&config, "pm", "M").is_some(),
        "another provider's price row for the same model must stay"
    );

    assert_eq!(
        serde_json::to_value(&config.providers[pm_index]).expect("encode pm after"),
        pm_before,
        "a manual provider must be byte-for-byte unchanged"
    );
    assert_eq!(
        serde_json::to_value(&config.providers[po_index]).expect("encode po after"),
        po_before,
        "a provider bound to another template must be byte-for-byte unchanged"
    );
    assert_eq!(
        serde_json::to_value(&config.keys).expect("encode keys after"),
        keys_before,
        "local keys must be byte-for-byte unchanged"
    );
    assert_eq!(
        serde_json::to_value(&config.terminal_syncs).expect("encode terminal syncs after"),
        terminal_before,
        "terminal-sync records must be byte-for-byte unchanged"
    );
}

/// REQ-001 / REQ-002 / AC-002: a sync deletes a removed model's mapping and
/// records the model in the ignored set exactly once; a later sync whose list
/// contains the model again adds no mapping and leaves the ignored set
/// unchanged; `apply_restore_provider_model` rebuilds the mapping from the
/// persisted template data and drops the ignored record. A sync never re-enables
/// an existing mapping whose model is still listed.
#[test]
fn removed_models_stay_ignored_until_restore_and_syncs_never_re_enable() {
    let previous = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![
            template_model("A", Some("Local A"), None, true),
            template_model("M", Some("Local M"), None, true),
        ],
    );
    let mut config = GatewayConfig::default();
    seed_template(&mut config, previous.clone());
    let mut provider = bound_provider("p", "t");
    provider.mappings = vec![
        mapping_for(&previous.models[0], &previous),
        mapping_for(&previous.models[1], &previous),
    ];
    config.providers.push(provider);

    let sync = |config: &mut GatewayConfig, ids: &[&str]| {
        let data: Vec<Value> = ids.iter().map(|id| json!({"id": id})).collect();
        let body = json!({ "data": data }).to_string();
        apply_template_sync_with(config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
            .expect("the sync must succeed");
    };

    // 1. The first sync removes M, deletes its mapping and ignores it once.
    sync(&mut config, &["A"]);
    {
        let provider = config
            .providers
            .iter()
            .find(|provider| provider.id == "p")
            .expect("the bound provider must exist");
        assert!(
            find_mapping(provider, "M").is_none(),
            "the removed model's mapping must be deleted"
        );
        assert_eq!(
            provider.ignored_models,
            vec!["M".to_string()],
            "the removed model must be written to the ignored set exactly once"
        );
    }

    // 2. A later sync returning M must not add a mapping and must not touch the
    // ignored set.
    sync(&mut config, &["A", "M"]);
    {
        let provider = config
            .providers
            .iter()
            .find(|provider| provider.id == "p")
            .expect("the bound provider must exist");
        assert!(
            find_mapping(provider, "M").is_none(),
            "a sync must not resurrect an ignored model"
        );
        assert_eq!(
            provider.ignored_models,
            vec!["M".to_string()],
            "a returning model must not duplicate its ignored record"
        );
    }

    // 3. Restore rebuilds the mapping from the persisted template data and drops
    // the ignored record.
    apply_restore_provider_model(&mut config, "p", "M", |_next| Ok(()))
        .expect("an ignored model present in the persisted template must restore");
    {
        let provider = config
            .providers
            .iter()
            .find(|provider| provider.id == "p")
            .expect("the bound provider must exist");
        assert!(
            !provider.ignored_models.iter().any(|id| id == "M"),
            "the restored model must leave the ignored set"
        );
        let m = find_mapping(provider, "M").expect("the restored mapping must exist");
        assert!(m.enabled, "the restored mapping is enabled");
        assert_eq!(m.local_model, "M");
    }

    // 4. A sync must never re-enable an existing mapping whose model is still
    // listed.
    {
        let provider = config
            .providers
            .iter_mut()
            .find(|provider| provider.id == "p")
            .expect("the bound provider must exist");
        provider
            .mappings
            .iter_mut()
            .find(|mapping| mapping.upstream_model == "A")
            .expect("mapping A must exist")
            .enabled = false;
    }
    sync(&mut config, &["A", "M"]);
    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "p")
        .expect("the bound provider must exist");
    assert!(
        !find_mapping(provider, "A")
            .expect("mapping A must stay")
            .enabled,
        "a sync must not re-enable a mapping whose model is still listed"
    );
    assert!(
        find_mapping(provider, "M").is_some(),
        "the restored M mapping must survive a sync that lists it"
    );
}

/// AC-013: a source-provided display name replaces the template value, but a
/// mapping the operator renamed locally keeps its name.
#[test]
fn sync_source_names_replace_template_values_while_local_mapping_renames_survive() {
    let previous = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![
            template_model("a", Some("Tpl A"), None, true),
            template_model("b", Some("Tpl B"), None, true),
        ],
    );
    let mut config = GatewayConfig::default();
    config.provider_templates.push(ProviderTemplateState {
        template_id: "t".to_string(),
        template: Some(previous.clone()),
        synced_at: Some(1),
        source: Some(SYNC_URL.to_string()),
    });

    let mut provider = bound_provider("p", "t");
    let mapping_a = mapping_for(&previous.models[0], &previous);
    let mut mapping_b = mapping_for(&previous.models[1], &previous);
    mapping_b.display_name = Some("My B".to_string());
    provider.mappings = vec![mapping_a, mapping_b];
    config.providers.push(provider);

    let body = json!({"data": [{"id": "a", "name": "Source A"}, {"id": "b", "name": "Source B"}]})
        .to_string();
    let view = apply_template_sync_with(&mut config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
        .expect("the sync must succeed");

    let template_a = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "a")
        .expect("template a");
    let template_b = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "b")
        .expect("template b");
    assert_eq!(template_a.display_name.as_deref(), Some("Source A"));
    assert_eq!(template_b.display_name.as_deref(), Some("Source B"));

    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "p")
        .expect("the bound provider must exist");
    assert_eq!(
        find_mapping(provider, "a").expect("mapping a").display_name.as_deref(),
        Some("Source A"),
        "a mapping that still equals the template value follows the source"
    );
    assert_eq!(
        find_mapping(provider, "b").expect("mapping b").display_name.as_deref(),
        Some("My B"),
        "a locally renamed mapping keeps its name"
    );
}

// ---------------------------------------------------------------------------
// Create-from-template (REQ-006, AC-007)
// ---------------------------------------------------------------------------

/// REQ-006 / AC-007: creating a provider from a template copies only its
/// enabled models, derives each mapping's effective protocol, leaves the
/// default model empty and writes no price rows.
#[test]
fn create_from_template_copies_enabled_models_only_and_writes_no_prices() {
    let mut config = GatewayConfig::default();
    seed_template(
        &mut config,
        template_with_models(
            "t",
            None,
            UpstreamProtocol::ChatCompletions,
            vec![
                template_model(
                    "enabled-responses",
                    Some("Enabled Responses"),
                    Some(UpstreamProtocol::Responses),
                    true,
                ),
                template_model("enabled-inherit", Some("Enabled Inherit"), None, true),
                template_model(
                    "disabled-model",
                    Some("Disabled"),
                    Some(UpstreamProtocol::Responses),
                    false,
                ),
            ],
        ),
    );
    let captured: RefCell<Option<GatewayConfig>> = RefCell::new(None);

    let provider = apply_create_provider_from_template(
        &mut config,
        "t",
        "My Provider",
        "https://my.example.com/v1",
        UpstreamProtocol::ChatCompletions,
        "sk-secret",
        |next| {
            *captured.borrow_mut() = Some(next.clone());
            Ok(())
        },
    )
    .expect("a non-blank API key must create the provider");

    assert_eq!(provider.template_id.as_deref(), Some("t"));
    assert_eq!(provider.default_model, None, "the default model stays empty");
    assert!(provider.ignored_models.is_empty());
    assert_eq!(
        provider.mappings.len(),
        2,
        "only the enabled models produce mappings"
    );
    let responses = find_mapping(&provider, "enabled-responses").expect("enabled responses mapping");
    assert_eq!(responses.local_model, "enabled-responses");
    assert_eq!(responses.upstream_model, "enabled-responses");
    assert!(responses.enabled);
    assert_eq!(responses.display_name.as_deref(), Some("Enabled Responses"));
    assert_eq!(responses.protocol, Some(UpstreamProtocol::Responses));
    let inherit = find_mapping(&provider, "enabled-inherit").expect("enabled inherit mapping");
    assert_eq!(
        inherit.protocol, None,
        "a model matching the provider protocol stays as follow-the-provider"
    );
    assert!(
        find_mapping(&provider, "disabled-model").is_none(),
        "a disabled model produces no mapping"
    );
    assert!(
        config.model_prices.is_empty(),
        "creation must not write price rows"
    );

    let persisted = captured.into_inner().expect("creation must persist");
    assert!(
        persisted
            .providers
            .iter()
            .any(|candidate| candidate.id == provider.id),
        "the persisted config must contain the new provider"
    );
    assert!(
        persisted.model_prices.is_empty(),
        "the persisted config must carry no price rows"
    );
}

/// Creating a provider from a template copies each enabled model's currency
/// into its price row verbatim, alongside the unchanged numeric rates.
#[test]
fn create_from_template_copies_model_currency_into_price_rows() {
    let mut config = GatewayConfig::default();
    let mut cny_model = template_model("cny-model", Some("CNY Model"), None, true);
    cny_model.currency = Currency::Cny;
    cny_model.input = 7.0;
    cny_model.output = 14.0;
    let mut usd_model = template_model("usd-model", Some("USD Model"), None, true);
    usd_model.currency = Currency::Usd;
    usd_model.input = 1.0;
    usd_model.output = 2.0;
    seed_template(
        &mut config,
        template_with_models(
            "t",
            None,
            UpstreamProtocol::ChatCompletions,
            vec![cny_model, usd_model],
        ),
    );

    let provider = apply_create_provider_from_template(
        &mut config,
        "t",
        "Currency Provider",
        "https://currency.example.com/v1",
        UpstreamProtocol::ChatCompletions,
        "sk-secret",
        |_next| Ok(()),
    )
    .expect("a non-blank API key must create the provider");

    let cny_row = find_price_row(&config, &provider.id, "cny-model")
        .expect("the CNY model's price row");
    assert_eq!(cny_row.currency, Currency::Cny);
    assert_eq!(cny_row.input, 7.0, "the numeric rate must not be converted");
    assert_eq!(cny_row.output, 14.0);
    let usd_row = find_price_row(&config, &provider.id, "usd-model")
        .expect("the USD model's price row");
    assert_eq!(usd_row.currency, Currency::Usd);
    assert_eq!(usd_row.input, 1.0);
    assert_eq!(usd_row.output, 2.0);
}

/// Creating a provider from a template must carry the gateway display name:
/// a missing template display name is completed from the upstream identifier
/// so the new mapping never stays empty.
#[test]
fn create_from_template_completes_missing_display_name() {
    let mut config = GatewayConfig::default();
    seed_template(
        &mut config,
        template_with_models(
            "t",
            None,
            UpstreamProtocol::ChatCompletions,
            vec![
                template_model("my-model-x", None, None, true),
                template_model("  ", None, None, true),
            ]
            .into_iter()
            .filter(|model| !model.upstream_model.trim().is_empty())
            .collect(),
        ),
    );

    let provider = apply_create_provider_from_template(
        &mut config,
        "t",
        "My Provider",
        "https://my.example.com/v1",
        UpstreamProtocol::ChatCompletions,
        "sk-secret",
        |_next| Ok(()),
    )
    .expect("creation must succeed");

    let mapping = provider
        .mappings
        .iter()
        .find(|mapping| mapping.upstream_model == "my-model-x")
        .expect("the enabled model must produce a mapping");
    assert_eq!(
        mapping.display_name.as_deref(),
        Some("My Model X"),
        "a missing template display name must be completed from the identifier"
    );
}

/// REQ-006 / AC-007: an empty or whitespace-only API key rejects the creation
/// with a readable error, leaves the config field-for-field unchanged and never
/// calls the persistence seam.
#[test]
fn create_from_template_requires_api_key_and_writes_nothing() {
    for api_key in ["", "   "] {
        let mut config = GatewayConfig::default();
        let before = serde_json::to_value(&config).expect("encode config before");
        let calls = Cell::new(0usize);

        let error = apply_create_provider_from_template(
            &mut config,
            "opencode-zen",
            "My OpenCode",
            "https://my-zen.example.com/v1",
            UpstreamProtocol::ChatCompletions,
            api_key,
            |_next| {
                calls.set(calls.get() + 1);
                Ok(())
            },
        )
        .expect_err("a blank API key must be rejected");

        assert!(
            !error.trim().is_empty(),
            "rejecting a blank key must report a readable message"
        );
        assert_eq!(calls.get(), 0, "the persist seam must not run when the key is blank");
        assert_eq!(
            before,
            serde_json::to_value(&config).expect("encode config after"),
            "a rejected creation must write nothing"
        );
    }
}

/// REQ-006: a blank name or base URL falls back to the template value while
/// the protocol argument still wins.
#[test]
fn create_from_template_blank_name_and_base_url_fall_back_to_template() {
    let template = find_builtin_template("opencode-go").expect("the snapshot must parse");
    let mut config = GatewayConfig::default();

    let provider = apply_create_provider_from_template(
        &mut config,
        "opencode-go",
        "",
        "   ",
        UpstreamProtocol::ChatCompletions,
        "sk-secret",
        |_next| Ok(()),
    )
    .expect("blank name and base_url must fall back to the template");

    assert_eq!(provider.name, template.name);
    assert_eq!(provider.base_url, template.base_url);
    assert_eq!(provider.protocol, UpstreamProtocol::ChatCompletions);
}

// ---------------------------------------------------------------------------
// Delete and restore (REQ-008, AC-009)
// ---------------------------------------------------------------------------

/// REQ-008 / AC-009: deleting a model removes its mapping and its
/// provider-scoped price row for both bound and manual providers; a bound
/// provider records the model in the ignored set exactly once, and an unknown
/// provider is an error that writes nothing.
#[test]
fn delete_model_removes_mapping_and_price_row_for_bound_and_manual_providers() {
    // A bound provider that already ignores the model keeps exactly one record.
    let mut config = GatewayConfig::default();
    let mut bound = bound_provider("bound", "t");
    bound.mappings = vec![model_mapping("model-m")];
    bound.ignored_models = vec!["model-m".to_string()];
    config.providers.push(bound);
    config.model_prices.push(price_row("bound", "model-m"));

    apply_delete_provider_model(&mut config, "bound", "model-m", |_next| Ok(()))
        .expect("deleting a bound mapping must succeed");
    let bound = config
        .providers
        .iter()
        .find(|provider| provider.id == "bound")
        .expect("the bound provider must exist");
    assert!(
        find_mapping(bound, "model-m").is_none(),
        "the deleted mapping must be removed"
    );
    assert_eq!(
        bound
            .ignored_models
            .iter()
            .filter(|id| id.as_str() == "model-m")
            .count(),
        1,
        "the ignored record must be written exactly once"
    );
    assert!(
        find_price_row(&config, "bound", "model-m").is_none(),
        "the bound provider's price row must be removed"
    );

    // A manual provider removes the mapping and its row but writes no ignored record.
    let mut config = GatewayConfig::default();
    let mut manual = bound_provider("manual", "t");
    manual.template_id = None;
    manual.mappings = vec![model_mapping("model-m")];
    config.providers.push(manual);
    config.model_prices.push(price_row("manual", "model-m"));

    apply_delete_provider_model(&mut config, "manual", "model-m", |_next| Ok(()))
        .expect("deleting a manual mapping must succeed");
    let manual = config
        .providers
        .iter()
        .find(|provider| provider.id == "manual")
        .expect("the manual provider must exist");
    assert!(find_mapping(manual, "model-m").is_none());
    assert!(
        manual.ignored_models.is_empty(),
        "a manual provider must not record an ignored model"
    );
    assert!(
        find_price_row(&config, "manual", "model-m").is_none(),
        "a manual provider's price row is removed with the mapping"
    );

    // An unknown provider is an error that writes nothing.
    let before = serde_json::to_value(&config).expect("encode config");
    let error = apply_delete_provider_model(&mut config, "no-such-provider", "model-m", |_next| {
        Ok(())
    })
    .expect_err("an unknown provider must be an error");
    assert!(
        !error.trim().is_empty(),
        "rejecting an unknown provider must report a readable message"
    );
    assert_eq!(
        before,
        serde_json::to_value(&config).expect("encode config"),
        "an unknown provider must write nothing"
    );
}

/// REQ-008 / AC-009 counterexample: after deleting a model, a later sync whose
/// source still lists it must not resurrect the mapping or a price row, while
/// other source models still propagate.
#[test]
fn delete_model_survives_later_template_sync() {
    let previous = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![template_model("model-m", Some("Model M"), None, true)],
    );
    let mut config = GatewayConfig::default();
    config.provider_templates.push(ProviderTemplateState {
        template_id: "t".to_string(),
        template: Some(previous.clone()),
        synced_at: Some(1),
        source: Some(SYNC_URL.to_string()),
    });
    let mut provider = bound_provider("p", "t");
    provider.mappings = vec![mapping_for(&previous.models[0], &previous)];
    config.providers.push(provider);
    config.model_prices.push(price_row("p", "model-m"));

    apply_delete_provider_model(&mut config, "p", "model-m", |_next| Ok(()))
        .expect("deleting a mapped model must succeed");

    let body = json!({
        "data": [
            {"id": "model-m", "name": "Model M"},
            {"id": "other-model", "name": "Other"}
        ]
    })
    .to_string();
    apply_template_sync_with(&mut config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
        .expect("the sync must succeed");

    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "p")
        .expect("the bound provider must exist");
    assert!(
        find_mapping(provider, "model-m").is_none(),
        "a template sync must not resurrect a deleted model"
    );
    assert!(
        provider
            .ignored_models
            .iter()
            .any(|id| id == "model-m"),
        "the ignored record must survive the sync"
    );
    assert!(
        find_mapping(provider, "other-model").is_some(),
        "the sync must still propagate the source's other models"
    );
    assert!(
        find_price_row(&config, "p", "model-m").is_none(),
        "an ignored model's price row must not be resurrected"
    );
    assert!(
        find_price_row(&config, "p", "other-model").is_none(),
        "a sync must not create a price row for a propagated model"
    );
}

/// REQ-008 / AC-009: restoring an ignored model rebuilds its mapping only — it
/// leaves the ignored set and never writes or modifies a price row.
#[test]
fn restore_model_rebuilds_the_mapping_without_touching_prices() {
    let mut config = GatewayConfig::default();
    seed_template(
        &mut config,
        template_with_models(
            "t",
            Some(SYNC_URL),
            UpstreamProtocol::ChatCompletions,
            vec![template_model(
                "model-m",
                Some("Current Official"),
                Some(UpstreamProtocol::Responses),
                true,
            )],
        ),
    );
    let mut provider = bound_provider("p", "t");
    provider.ignored_models = vec!["model-m".to_string()];
    config.providers.push(provider);
    let prices_before = config.model_prices.clone();

    apply_restore_provider_model(&mut config, "p", "model-m", |_next| Ok(()))
        .expect("an ignored model must be restorable");

    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "p")
        .expect("the bound provider must exist");
    assert!(
        !provider.ignored_models.iter().any(|id| id == "model-m"),
        "the restored model must leave the ignored set"
    );
    let mapping = find_mapping(provider, "model-m").expect("the restored mapping must exist");
    assert!(mapping.enabled, "a restored mapping is enabled");
    assert_eq!(mapping.local_model, "model-m");
    assert_eq!(mapping.upstream_model, "model-m");
    assert_eq!(mapping.display_name.as_deref(), Some("Current Official"));
    assert_eq!(mapping.protocol, Some(UpstreamProtocol::Responses));
    assert_eq!(
        config.model_prices, prices_before,
        "restore must not write or modify a price row"
    );
}

/// Restore boundary / REQ-008: an ignored model the template no longer carries
/// reports an actionable error and writes nothing.
#[test]
fn restore_model_missing_from_template_reports_error_and_writes_nothing() {
    let mut config = GatewayConfig::default();
    seed_template(
        &mut config,
        template_with_models(
            "t",
            Some(SYNC_URL),
            UpstreamProtocol::ChatCompletions,
            vec![],
        ),
    );
    let mut provider = bound_provider("p", "t");
    provider.ignored_models = vec!["ghost-model".to_string()];
    config.providers.push(provider);

    let before = serde_json::to_value(&config).expect("encode config before");
    let error = apply_restore_provider_model(&mut config, "p", "ghost-model", |_next| Ok(()))
        .expect_err("an ignored model the template no longer has must fail");
    assert!(
        error.contains("ghost-model"),
        "the error must name the missing model: {error}"
    );
    assert_eq!(
        before,
        serde_json::to_value(&config).expect("encode config after"),
        "a failed restore must write nothing"
    );
    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "p")
        .expect("the bound provider must exist");
    assert!(
        provider.mappings.is_empty(),
        "no mapping may be created for a model the template does not have"
    );
}

/// Restore boundary / REQ-008: only an ignored model may be restored; asking to
/// restore a model that is still present is an error that writes nothing.
#[test]
fn restore_model_not_ignored_reports_error() {
    let mut config = GatewayConfig::default();
    seed_template(
        &mut config,
        template_with_models(
            "t",
            Some(SYNC_URL),
            UpstreamProtocol::ChatCompletions,
            vec![template_model("model-m", Some("Model M"), None, true)],
        ),
    );
    let mut provider = bound_provider("p", "t");
    provider.mappings = vec![model_mapping("model-m")];
    config.providers.push(provider);
    config.model_prices.push(price_row("p", "model-m"));

    let before = serde_json::to_value(&config).expect("encode config before");
    let error = apply_restore_provider_model(&mut config, "p", "model-m", |_next| Ok(()))
        .expect_err("a model that was never deleted must not be restorable");
    assert!(
        !error.trim().is_empty(),
        "the rejection must report a readable message"
    );
    assert_eq!(
        before,
        serde_json::to_value(&config).expect("encode config after"),
        "a rejected restore must write nothing"
    );
}

/// REQ-008 / AC-009: a persistence failure in any maintenance operation returns
/// an error and leaves the whole configuration field-for-field identical.
#[test]
fn maintenance_persist_failure_leaves_config_unchanged() {
    // create
    {
        let mut config = GatewayConfig::default();
        seed_template(
            &mut config,
            template_with_models(
                "t",
                None,
                UpstreamProtocol::ChatCompletions,
                vec![template_model("model-m", Some("Model M"), None, true)],
            ),
        );
        let before = serde_json::to_value(&config).expect("encode config before");
        let error = apply_create_provider_from_template(
            &mut config,
            "t",
            "My Provider",
            "https://my.example.com/v1",
            UpstreamProtocol::ChatCompletions,
            "sk-secret",
            |_next| Err("disk full".to_string()),
        )
        .expect_err("a failed persist must fail the creation");
        assert!(
            error.contains("disk full"),
            "the persistence reason must surface: {error}"
        );
        assert_eq!(
            before,
            serde_json::to_value(&config).expect("encode config after"),
            "a failed creation must leave the config untouched"
        );
    }

    // delete
    {
        let mut config = GatewayConfig::default();
        seed_template(
            &mut config,
            template_with_models("t", Some(SYNC_URL), UpstreamProtocol::ChatCompletions, vec![]),
        );
        let mut provider = bound_provider("p", "t");
        provider.mappings = vec![model_mapping("model-m")];
        config.providers.push(provider);
        config.model_prices.push(price_row("p", "model-m"));

        let before = serde_json::to_value(&config).expect("encode config before");
        let error = apply_delete_provider_model(&mut config, "p", "model-m", |_next| {
            Err("disk full".to_string())
        })
        .expect_err("a failed persist must fail the deletion");
        assert!(
            error.contains("disk full"),
            "the persistence reason must surface: {error}"
        );
        assert_eq!(
            before,
            serde_json::to_value(&config).expect("encode config after"),
            "a failed deletion must leave the config untouched"
        );
    }

    // restore
    {
        let mut config = GatewayConfig::default();
        seed_template(
            &mut config,
            template_with_models(
                "t",
                Some(SYNC_URL),
                UpstreamProtocol::ChatCompletions,
                vec![template_model("model-m", Some("Model M"), None, true)],
            ),
        );
        let mut provider = bound_provider("p", "t");
        provider.ignored_models = vec!["model-m".to_string()];
        config.providers.push(provider);

        let before = serde_json::to_value(&config).expect("encode config before");
        let error = apply_restore_provider_model(&mut config, "p", "model-m", |_next| {
            Err("disk full".to_string())
        })
        .expect_err("a failed persist must fail the restore");
        assert!(
            error.contains("disk full"),
            "the persistence reason must surface: {error}"
        );
        assert_eq!(
            before,
            serde_json::to_value(&config).expect("encode config after"),
            "a failed restore must leave the config untouched"
        );
    }
}

// ---------------------------------------------------------------------------
// Template maintenance commands (REQ-007 backing store)
// ---------------------------------------------------------------------------

/// REQ-007: upserting edits a built-in and adds a custom template without any
/// snapshot version or price field.
#[test]
fn test_template_upsert_edits_existing_and_creates_new() {
    let mut config = GatewayConfig::default();
    let mut modified_builtin = builtin_templates()
        .expect("built-in templates")
        .into_iter()
        .find(|template| template.id == "opencode-go")
        .expect("opencode-go exists");

    modified_builtin.name = "OpenCode Go Custom".to_string();
    modified_builtin.base_url = "https://custom.zen/v1".to_string();

    let views = apply_upsert_provider_template(&mut config, modified_builtin, |_| Ok(()))
        .expect("upsert should succeed");

    let zen_view = views
        .iter()
        .find(|view| view.template.id == "opencode-go")
        .expect("the opencode-go view must exist");
    assert_eq!(zen_view.template.name, "OpenCode Go Custom");
    assert_eq!(zen_view.template.base_url, "https://custom.zen/v1");
    assert!(!zen_view.from_snapshot);

    let new_custom = ProviderTemplate {
        id: "my-custom-tpl".to_string(),
        name: "My Custom Template".to_string(),
        description: "A custom test template".to_string(),
        base_url: "https://myapi.com/v1".to_string(),
        protocol: UpstreamProtocol::ChatCompletions,
        source: String::new(),
        models_url: None,
        models: vec![],
        icon: Some("openai".to_string()),
        ..ProviderTemplate::default()
    };

    let views2 = apply_upsert_provider_template(&mut config, new_custom, |_| Ok(()))
        .expect("custom template upsert should succeed");

    let custom_view = views2
        .iter()
        .find(|view| view.template.id == "my-custom-tpl")
        .expect("the custom template must be present");
    assert_eq!(custom_view.template.name, "My Custom Template");
    assert_eq!(custom_view.template.icon.as_deref(), Some("openai"));
}

#[test]
fn test_template_delete_fails_when_used_by_provider() {
    let mut config = GatewayConfig::default();
    config.providers.push(GatewayUpstreamProvider {
        id: "p1".to_string(),
        name: "Active Provider".to_string(),
        template_id: Some("opencode-zen".to_string()),
        ..Default::default()
    });

    let err = apply_delete_provider_template(&mut config, "opencode-zen", |_| Ok(()))
        .expect_err("should reject deleting a template that is in use");

    assert!(err.contains("currently used by upstream provider 'Active Provider'"));
}

#[test]
fn test_template_delete_succeeds_when_unused() {
    let mut config = GatewayConfig::default();
    let views = apply_delete_provider_template(&mut config, "commandcode-max", |_| Ok(()))
        .expect("delete should succeed");

    assert!(views.iter().all(|view| view.template.id != "commandcode-max"));
    assert!(config.deleted_template_ids.contains(&"commandcode-max".to_string()));
}

// ---------------------------------------------------------------------------
// Synced model-name completion (REQ-001, REQ-002, REQ-003, AC-001..AC-006, AC-008)
// ---------------------------------------------------------------------------

/// AC-001 / REQ-001: a source name that stops short of the upstream identifier
/// is completed with the identifier segment's uncovered remainder, while the
/// stored upstream identifier stays untouched.
#[test]
fn sync_completes_a_truncated_source_name_with_the_identifier_remainder() {
    let models = sync_models(
        json!({"data": [{"id": "poolside/laguna-s-2.1-free", "name": "Laguna S 2.1"}]}),
    );
    assert_eq!(models.len(), 1);
    let model = &models[0];
    assert_eq!(model.upstream_model, "poolside/laguna-s-2.1-free");
    assert_eq!(
        model.display_name.as_deref(),
        Some("Laguna S 2.1 Free"),
        "the display name must cover the identifier's trailing `free` token"
    );
}

/// AC-002 / REQ-002: a source name that already covers its identifier segment
/// is stored byte-identical (trimmed only): no vendor prefix is added and no
/// word is duplicated, even when the name carries extra content.
#[test]
fn sync_keeps_already_complete_source_names_byte_identical() {
    let models = sync_models(json!({"data": [
        {"id": "gpt-5.6-sol", "name": "GPT-5.6 Sol"},
        {"id": "Qwen/Qwen3.8-Max-0902", "name": "Qwen 3.8 Max 0902"},
        {"id": "zai-org/GLM-5.3", "name": "GLM-5.3"},
        {"id": "deepseek/deepseek-v4-pro", "name": "DeepSeek V4 Pro (latest)"},
        {"id": "xiaomi/mimo-v2.5-pro", "name": "MiMo V2.5 Pro"}
    ]}));
    let expected = [
        ("gpt-5.6-sol", "GPT-5.6 Sol"),
        ("Qwen/Qwen3.8-Max-0902", "Qwen 3.8 Max 0902"),
        ("zai-org/GLM-5.3", "GLM-5.3"),
        ("deepseek/deepseek-v4-pro", "DeepSeek V4 Pro (latest)"),
        ("xiaomi/mimo-v2.5-pro", "MiMo V2.5 Pro"),
    ];
    assert_eq!(models.len(), expected.len());
    for (model, (identifier, name)) in models.iter().zip(expected.iter()) {
        assert_eq!(model.upstream_model, *identifier);
        assert_eq!(
            model.display_name.as_deref(),
            Some(*name),
            "the complete source name for {identifier} must be preserved verbatim"
        );
    }
}

/// AC-003 / REQ-003: a missing or blank source name completes the previously
/// stored display name for the same identifier, and an identifier with no
/// stored name at all is transformed from its last path segment.
#[test]
fn sync_completes_a_stored_name_and_transforms_bare_identifiers_for_missing_names() {
    // An id-only entry completes the previously stored display name.
    let mut config = seeded_config(
        UpstreamProtocol::ChatCompletions,
        vec![template_model(
            "tencent/hy3-paid",
            Some("Tencent Hy3"),
            None,
            true,
        )],
    );
    let body = json!({"data": [{"id": "tencent/hy3-paid"}]}).to_string();
    let view = apply_template_sync_with(&mut config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
        .expect("the id-only payload must parse");
    let stored = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "tencent/hy3-paid")
        .expect("the synced model must be present");
    assert_eq!(
        stored.display_name.as_deref(),
        Some("Tencent Hy3 Paid"),
        "the stored base name must gain the identifier's uncovered `paid` token"
    );

    // A bare identifier with no stored name is transformed on its own.
    let bare = sync_models(json!({"data": [{"id": "hy3-paid"}]}));
    assert_eq!(bare.len(), 1);
    assert_eq!(
        bare[0].display_name.as_deref(),
        Some("Hy3 Paid"),
        "a name-less entry without a stored name stores the transformed segment"
    );

    // A string entry with no stored name behaves the same way.
    let string_entry = sync_models(json!({"data": ["hy3-paid"]}));
    assert_eq!(string_entry.len(), 1);
    assert_eq!(
        string_entry[0].display_name.as_deref(),
        Some("Hy3 Paid"),
        "a string entry without a stored name stores the transformed segment"
    );

    // A whitespace-only source name counts as missing.
    let blank = sync_models(json!({"data": [{"id": "hy3-paid", "name": "   "}]}));
    assert_eq!(blank.len(), 1);
    assert_eq!(
        blank[0].display_name.as_deref(),
        Some("Hy3 Paid"),
        "a blank source name must fall back to the transformed segment"
    );
}

/// AC-004 / REQ-004: a sync that changes only the display name leaves the
/// local model id, the upstream model, the protocol, the enabled flag, the
/// price rows and the ignored set byte-identical.
#[test]
fn sync_changing_only_the_display_name_leaves_every_other_field_byte_identical() {
    let previous = ProviderTemplateModel {
        upstream_model: "poolside/laguna-s-2.1-free".to_string(),
        local_model: Some("laguna-local".to_string()),
        display_name: Some("Laguna S 2.1".to_string()),
        protocol: Some(UpstreamProtocol::Responses),
        enabled: false,
        ..ProviderTemplateModel::default()
    };
    let mut config = seeded_config(UpstreamProtocol::ChatCompletions, vec![previous.clone()]);
    let mut provider = bound_provider("p", "t");
    provider.mappings = vec![model_mapping("other-model")];
    provider.ignored_models = vec!["other-model".to_string()];
    config.providers.push(provider);
    config.model_prices = vec![
        price_row("p", "poolside/laguna-s-2.1-free"),
        price_row("p", "other-model"),
    ];
    let prices_before = config.model_prices.clone();
    let ignored_before = config.providers[0].ignored_models.clone();

    let body = json!({"data": [{"id": "poolside/laguna-s-2.1-free", "name": "Laguna S 2.1"}]})
        .to_string();
    let view = apply_template_sync_with(&mut config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
        .expect("the sync must succeed");

    assert_eq!(view.template.models.len(), 1);
    let model = &view.template.models[0];
    assert_eq!(
        model.display_name.as_deref(),
        Some("Laguna S 2.1 Free"),
        "only the display name may change"
    );
    assert_eq!(
        model.local_model, previous.local_model,
        "the local model id is never touched"
    );
    assert_eq!(
        model.upstream_model, previous.upstream_model,
        "the upstream model is never touched"
    );
    assert_eq!(
        model.protocol, previous.protocol,
        "an unlabeled entry keeps the previous protocol"
    );
    assert_eq!(
        model.enabled, previous.enabled,
        "the local enabled flag always survives"
    );
    assert_eq!(
        config.model_prices, prices_before,
        "a sync must never create or modify a price row"
    );
    assert_eq!(
        config.providers[0].ignored_models, ignored_before,
        "a sync must never touch the ignored set"
    );
}

/// AC-005 / REQ-005: the completed template name reaches a derived mapping
/// that still equals the previous template value, while a locally renamed
/// mapping keeps the operator's name.
#[test]
fn sync_completed_names_reach_only_untouched_derived_mappings() {
    let previous = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![
            template_model(
                "poolside/laguna-s-2.1-free",
                Some("Laguna S 2.1"),
                None,
                true,
            ),
            template_model("tencent/hy3-paid", Some("Tencent Hy3"), None, true),
        ],
    );
    let mut config = GatewayConfig::default();
    config.provider_templates.push(ProviderTemplateState {
        template_id: "t".to_string(),
        template: Some(previous.clone()),
        synced_at: Some(1),
        source: Some(SYNC_URL.to_string()),
    });

    let mut provider = bound_provider("p", "t");
    let mapping_a = mapping_for(&previous.models[0], &previous);
    let mut mapping_b = mapping_for(&previous.models[1], &previous);
    mapping_b.display_name = Some("My Hy3".to_string());
    provider.mappings = vec![mapping_a, mapping_b];
    config.providers.push(provider);

    let body = json!({"data": [
        {"id": "poolside/laguna-s-2.1-free", "name": "Laguna S 2.1"},
        {"id": "tencent/hy3-paid", "name": "Tencent Hy3"}
    ]})
    .to_string();
    let view = apply_template_sync_with(&mut config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
        .expect("the sync must succeed");

    let template_name = |id: &str| {
        view.template
            .models
            .iter()
            .find(|model| model.upstream_model == id)
            .unwrap_or_else(|| panic!("the template model {id} must be present"))
            .display_name
            .clone()
    };
    assert_eq!(
        template_name("poolside/laguna-s-2.1-free").as_deref(),
        Some("Laguna S 2.1 Free")
    );
    assert_eq!(
        template_name("tencent/hy3-paid").as_deref(),
        Some("Tencent Hy3 Paid")
    );

    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "p")
        .expect("the bound provider must exist");
    assert_eq!(
        find_mapping(provider, "poolside/laguna-s-2.1-free")
            .expect("mapping A")
            .display_name
            .as_deref(),
        Some("Laguna S 2.1 Free"),
        "a mapping that still equals the previous template value takes the completed name"
    );
    assert_eq!(
        find_mapping(provider, "tencent/hy3-paid")
            .expect("mapping B")
            .display_name
            .as_deref(),
        Some("My Hy3"),
        "a locally renamed mapping keeps the operator's name"
    );
}

/// AC-006 / REQ-006: loading a configuration written before this change
/// rewrites no persisted name, and parsing the same model-list response twice
/// produces byte-identical completed names (never a doubled suffix).
#[test]
fn persisted_names_survive_load_and_repeat_syncs_keep_completed_names_byte_identical() {
    let persisted = json!({
        "provider_templates": [{
            "template_id": "t",
            "synced_at": 1,
            "source": SYNC_URL,
            "template": {
                "id": "t",
                "name": "T",
                "base_url": "https://tpl.example.com/v1",
                "models": [{
                    "upstream_model": "poolside/laguna-s-2.1-free",
                    "display_name": "Laguna S 2.1"
                }]
            }
        }]
    });
    let loaded: GatewayConfig =
        serde_json::from_value(persisted).expect("an older config must load");
    let round_tripped: GatewayConfig = serde_json::from_value(
        serde_json::to_value(&loaded).expect("encode the loaded config"),
    )
    .expect("the loaded config must round-trip");
    let stored = round_tripped
        .provider_templates
        .iter()
        .find(|state| state.template_id == "t")
        .expect("the template state must be present")
        .template
        .as_ref()
        .expect("the template must be present")
        .models
        .iter()
        .find(|model| model.upstream_model == "poolside/laguna-s-2.1-free")
        .expect("the stored model must be present");
    assert_eq!(
        stored.display_name.as_deref(),
        Some("Laguna S 2.1"),
        "loading without a sync must not rewrite a persisted name"
    );

    let mut config = seeded_config(
        UpstreamProtocol::ChatCompletions,
        vec![template_model(
            "poolside/laguna-s-2.1-free",
            Some("Laguna S 2.1"),
            None,
            true,
        )],
    );
    let body = json!({"data": [{"id": "poolside/laguna-s-2.1-free", "name": "Laguna S 2.1"}]})
        .to_string();
    let sync_once = |config: &mut GatewayConfig| {
        apply_template_sync_with(config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
            .expect("the sync must succeed")
            .template
            .models
            .iter()
            .find(|model| model.upstream_model == "poolside/laguna-s-2.1-free")
            .expect("the synced model must be present")
            .display_name
            .clone()
    };
    let first = sync_once(&mut config);
    let second = sync_once(&mut config);
    assert_eq!(
        first.as_deref(),
        Some("Laguna S 2.1 Free"),
        "the first sync completes the name"
    );
    assert_eq!(
        second, first,
        "parsing the same response twice must produce byte-identical names"
    );
    assert!(
        second
            .as_deref()
            .is_none_or(|name| !name.contains("Free Free")),
        "a repeat sync must never append the remainder twice"
    );
}

/// AC-008 / REQ-008: the verbatim live catalog captured from
/// `https://api.commandcode.ai/provider/v1/models` on 2026-09-20 (71 entries).
/// Every synced display name must cover its identifier segment's
/// alphanumerics in order, and the already-complete AC-002 names stay
/// byte-identical.
const LIVE_MODEL_CATALOG_2026_09_20: &str = r#"{"object":"list","data":[{"id":"claude-sonnet-5","object":"model","created":1789872913,"owned_by":"command-code","name":"Claude Sonnet 5","context_length":1000000,"supported_endpoints":["/messages"]},{"id":"claude-sonnet-4-6","object":"model","created":1789872913,"owned_by":"command-code","name":"Claude Sonnet 4.6","context_length":1000000,"supported_endpoints":["/messages"]},{"id":"claude-fable-5-1","object":"model","created":1789872913,"owned_by":"command-code","name":"Claude Fable 5.1","context_length":1000000,"supported_endpoints":["/messages"]},{"id":"claude-fable-5","object":"model","created":1789872913,"owned_by":"command-code","name":"Claude Fable 5","context_length":1000000,"supported_endpoints":["/messages"]},{"id":"claude-opus-5","object":"model","created":1789872913,"owned_by":"command-code","name":"Claude Opus 5","context_length":1000000,"supported_endpoints":["/messages"]},{"id":"claude-opus-4-8","object":"model","created":1789872913,"owned_by":"command-code","name":"Claude Opus 4.8","context_length":1000000,"supported_endpoints":["/messages"]},{"id":"claude-opus-4-7","object":"model","created":1789872913,"owned_by":"command-code","name":"Claude Opus 4.7","context_length":1000000,"supported_endpoints":["/messages"]},{"id":"claude-haiku-4-5-20251001","object":"model","created":1789872913,"owned_by":"command-code","name":"Claude Haiku 4.5","context_length":200000,"supported_endpoints":["/messages"]},{"id":"gpt-5.6-sol","object":"model","created":1789872913,"owned_by":"command-code","name":"GPT-5.6 Sol","context_length":1050000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"gpt-5.6-terra","object":"model","created":1789872913,"owned_by":"command-code","name":"GPT-5.6 Terra","context_length":1050000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"gpt-5.6-luna","object":"model","created":1789872913,"owned_by":"command-code","name":"GPT-5.6 Luna","context_length":1050000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"gpt-5.5","object":"model","created":1789872913,"owned_by":"command-code","name":"GPT-5.5","context_length":400000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"gpt-5.4","object":"model","created":1789872913,"owned_by":"command-code","name":"GPT-5.4","context_length":400000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"gpt-5.3-codex","object":"model","created":1789872913,"owned_by":"command-code","name":"GPT-5.3 Codex","context_length":400000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"gpt-5.4-mini","object":"model","created":1789872913,"owned_by":"command-code","name":"GPT-5.4 Mini","context_length":400000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"deepseek/deepseek-v4-pro","object":"model","created":1789872913,"owned_by":"command-code","name":"DeepSeek V4 Pro (latest)","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"deepseek/deepseek-v4-flash","object":"model","created":1789872913,"owned_by":"command-code","name":"DeepSeek V4 Flash (latest)","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"deepseek/deepseek-v4-flash-vision-exp","object":"model","created":1789872913,"owned_by":"command-code","name":"DeepSeek V4 Flash Vision (exp)","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"deepseek/deepseek-v4-flash-fast","object":"model","created":1789872913,"owned_by":"command-code","name":"DeepSeek V4 Flash Fast","context_length":1000000,"supported_endpoints":["/chat/completions"]},{"id":"deepseek/deepseek-v4.1-flash","object":"model","created":1789872913,"owned_by":"command-code","name":"DeepSeek V4.1 Flash","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"moonshotai/Kimi-K3","object":"model","created":1789872913,"owned_by":"command-code","name":"Kimi K3","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"moonshotai/Kimi-K2.7-Code","object":"model","created":1789872913,"owned_by":"command-code","name":"Kimi K2.7 Code","context_length":256000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"moonshotai/Kimi-K2.7-Code-Highspeed","object":"model","created":1789872913,"owned_by":"command-code","name":"Kimi K2.7 Code HighSpeed","context_length":262000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"moonshotai/Kimi-K2.6","object":"model","created":1789872913,"owned_by":"command-code","name":"Kimi K2.6","context_length":256000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"moonshotai/Kimi-K2.5","object":"model","created":1789872913,"owned_by":"command-code","name":"Kimi K2.5","context_length":256000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"z-ai/glm-5.3-flash","object":"model","created":1789872913,"owned_by":"command-code","name":"GLM-5.3 Flash","context_length":1048576,"supported_endpoints":["/chat/completions","/responses"]},{"id":"z-ai/glm-5.3-flashx","object":"model","created":1789872913,"owned_by":"command-code","name":"GLM-5.3 FlashX","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"zai-org/GLM-5.3","object":"model","created":1789872913,"owned_by":"command-code","name":"GLM-5.3","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"zai-org/GLM-5.2","object":"model","created":1789872913,"owned_by":"command-code","name":"GLM-5.2","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"zai-org/GLM-5.2-Fast","object":"model","created":1789872913,"owned_by":"command-code","name":"GLM-5.2 Fast","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"zai-org/GLM-5.1","object":"model","created":1789872913,"owned_by":"command-code","name":"GLM-5.1","context_length":200000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"zai-org/GLM-5","object":"model","created":1789872913,"owned_by":"command-code","name":"GLM-5","context_length":200000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"MiniMaxAI/MiniMax-M3","object":"model","created":1789872913,"owned_by":"command-code","name":"MiniMax M3","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"MiniMaxAI/MiniMax-M2.7","object":"model","created":1789872913,"owned_by":"command-code","name":"MiniMax M2.7","context_length":200000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"MiniMaxAI/MiniMax-M2.5","object":"model","created":1789872913,"owned_by":"command-code","name":"MiniMax M2.5","context_length":200000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"xiaomi/mimo-v2.5-pro","object":"model","created":1789872913,"owned_by":"command-code","name":"MiMo V2.5 Pro","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"xiaomi/mimo-v2.5","object":"model","created":1789872913,"owned_by":"command-code","name":"MiMo V2.5","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"Qwen/Qwen3.8-Omni-Flash","object":"model","created":1789872913,"owned_by":"command-code","name":"Qwen 3.8 Omni Flash","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"Qwen/Qwen3.8-Max-0902","object":"model","created":1789872913,"owned_by":"command-code","name":"Qwen 3.8 Max 0902","context_length":1000000,"supported_endpoints":["/chat/completions"]},{"id":"Qwen/Qwen3.8-Max","object":"model","created":1789872913,"owned_by":"command-code","name":"Qwen 3.8 Max","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"Qwen/Qwen3.8-27B","object":"model","created":1789872913,"owned_by":"command-code","name":"Qwen 3.8 27B","context_length":262144,"supported_endpoints":["/chat/completions","/responses"]},{"id":"Qwen/Qwen3.8-Flash","object":"model","created":1789872913,"owned_by":"command-code","name":"Qwen 3.8 Flash","context_length":1000000,"supported_endpoints":["/chat/completions"]},{"id":"Qwen/Qwen3.7-Max","object":"model","created":1789872913,"owned_by":"command-code","name":"Qwen 3.7 Max","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"Qwen/Qwen3.7-Plus","object":"model","created":1789872913,"owned_by":"command-code","name":"Qwen 3.7 Plus","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"Qwen/Qwen3.7-Flash","object":"model","created":1789872913,"owned_by":"command-code","name":"Qwen 3.7 Flash","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"Qwen/Qwen3.6-Max-Preview","object":"model","created":1789872913,"owned_by":"command-code","name":"Qwen 3.6 Max Preview","context_length":200000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"Qwen/Qwen3.6-Plus","object":"model","created":1789872913,"owned_by":"command-code","name":"Qwen 3.6 Plus","context_length":200000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"meituan/LongCat-2.0","object":"model","created":1789872913,"owned_by":"command-code","name":"LongCat 2.0","context_length":1048576,"supported_endpoints":["/chat/completions"]},{"id":"stepfun/Step-3.7-Flash","object":"model","created":1789872913,"owned_by":"command-code","name":"Step 3.7 Flash","context_length":256000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"stepfun/Step-3.5-Flash","object":"model","created":1789872913,"owned_by":"command-code","name":"Step 3.5 Flash","context_length":1000000,"supported_endpoints":["/chat/completions"]},{"id":"tencent/hy3-paid","object":"model","created":1789872913,"owned_by":"command-code","name":"Tencent Hy3","context_length":262144,"supported_endpoints":["/chat/completions","/responses"]},{"id":"tencent/hy4-preview","object":"model","created":1789872913,"owned_by":"command-code","name":"Tencent Hy4 Preview","context_length":1048576,"supported_endpoints":["/chat/completions"]},{"id":"google/gemini-3.8-flash","object":"model","created":1789872913,"owned_by":"command-code","name":"Gemini 3.8 Flash","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"google/gemini-3.7-flash","object":"model","created":1789872913,"owned_by":"command-code","name":"Gemini 3.7 Flash","context_length":1048576,"supported_endpoints":["/chat/completions"]},{"id":"google/gemini-3.6-flash","object":"model","created":1789872913,"owned_by":"command-code","name":"Gemini 3.6 Flash","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"google/gemini-3.5-flash","object":"model","created":1789872913,"owned_by":"command-code","name":"Gemini 3.5 Flash","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"google/gemini-3.5-flash-lite","object":"model","created":1789872913,"owned_by":"command-code","name":"Gemini 3.5 Flash Lite","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"google/gemini-3.1-flash-lite","object":"model","created":1789872913,"owned_by":"command-code","name":"Gemini 3.1 Flash Lite","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"sakana/fugu-ultra","object":"model","created":1789872913,"owned_by":"command-code","name":"Fugu Ultra","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"nvidia/nemotron-3-ultra-550b-a55b","object":"model","created":1789872913,"owned_by":"command-code","name":"Nemotron 3 Ultra","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"thinkingmachines/inkling","object":"model","created":1789872913,"owned_by":"command-code","name":"Inkling","context_length":256000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"thinkingmachines/inkling-small","object":"model","created":1789872913,"owned_by":"command-code","name":"Inkling Small","context_length":1000000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"poolside/laguna-s-2.1-free","object":"model","created":1789872913,"owned_by":"command-code","name":"Laguna S 2.1","context_length":256000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"inclusionai/ling-3.0-flash-sante:free","object":"model","created":1789872913,"owned_by":"command-code","name":"Ling 3.0 Flash Sante","context_length":262144,"supported_endpoints":["/chat/completions"]},{"id":"meta/muse-spark-1.1","object":"model","created":1789872913,"owned_by":"command-code","name":"Muse Spark 1.1","context_length":1048576,"supported_endpoints":["/chat/completions","/responses"]},{"id":"meta/muse-spark-1.2","object":"model","created":1789872913,"owned_by":"command-code","name":"Muse Spark 1.2","context_length":1048576,"supported_endpoints":["/chat/completions","/responses"]},{"id":"meta/muse-spark-1.2-contributor","object":"model","created":1789872913,"owned_by":"command-code","name":"Muse Spark 1.2 Contributor","context_length":1048576,"supported_endpoints":["/chat/completions","/responses"]},{"id":"meta/muse-spark-1.3","object":"model","created":1789872913,"owned_by":"command-code","name":"Muse Spark 1.3","context_length":1048576,"supported_endpoints":["/chat/completions","/responses"]},{"id":"meta/muse-spark-1.3-contributor","object":"model","created":1789872913,"owned_by":"command-code","name":"Muse Spark 1.3 Contributor","context_length":1048576,"supported_endpoints":["/chat/completions","/responses"]},{"id":"xai/grok-4.5","object":"model","created":1789872913,"owned_by":"command-code","name":"Grok 4.5","context_length":500000,"supported_endpoints":["/chat/completions","/responses"]},{"id":"xai/grok-4.6","object":"model","created":1789872913,"owned_by":"command-code","name":"Grok 4.6","context_length":500000,"supported_endpoints":["/chat/completions","/responses"]}]}"#;

/// The coverage rule from REQ-001 restated for the test: the identifier's last
/// `/`-separated segment (or the whole identifier when that segment is empty)
/// is covered when its alphanumeric characters appear in the display name in
/// order, compared case-insensitively.
fn identifier_segment_is_covered(identifier: &str, display_name: &str) -> bool {
    let segment = identifier.rsplit('/').next().unwrap_or(identifier);
    let segment = if segment.is_empty() {
        identifier
    } else {
        segment
    };
    let wanted: Vec<char> = segment
        .chars()
        .filter(|candidate| candidate.is_ascii_alphanumeric())
        .map(|candidate| candidate.to_ascii_lowercase())
        .collect();
    let mut available = display_name
        .chars()
        .filter(|candidate| candidate.is_ascii_alphanumeric())
        .map(|candidate| candidate.to_ascii_lowercase());
    wanted
        .iter()
        .all(|wanted| available.any(|candidate| candidate == *wanted))
}

#[test]
fn live_catalog_fixture_names_cover_their_identifier_segments() {
    let payload: Value =
        serde_json::from_str(LIVE_MODEL_CATALOG_2026_09_20).expect("the fixture must parse");
    let entries = payload
        .get("data")
        .and_then(Value::as_array)
        .expect("the fixture must carry a data array");
    assert_eq!(
        entries.len(),
        71,
        "the fixture must hold the 71-entry live payload verbatim"
    );

    let models = sync_models(serde_json::from_str(LIVE_MODEL_CATALOG_2026_09_20).expect(
        "the fixture must parse as a sync payload",
    ));
    // Every fixture entry declares at least one recognized endpoint now that
    // `/messages` is a supported declaration, so all 71 entries survive.
    assert_eq!(
        models.len(),
        71,
        "the sync keeps every fixture entry a recognized endpoint allows"
    );

    let claude = models
        .iter()
        .find(|model| model.upstream_model == "claude-sonnet-5")
        .expect("the `/messages`-declared claude model must now sync");
    assert_eq!(
        serde_json::to_value(claude.protocol).expect("serialize the claude protocol"),
        json!("anthropic_messages"),
        "a `/messages`-only fixture entry must sync as the native protocol"
    );

    for model in &models {
        let display = model.display_name.as_deref().unwrap_or_else(|| {
            panic!(
                "the synced model {} must carry a display name",
                model.upstream_model
            )
        });
        assert!(
            identifier_segment_is_covered(&model.upstream_model, display),
            "the display name {display:?} must cover the identifier segment of {}",
            model.upstream_model
        );
    }

    for (identifier, name) in [
        ("gpt-5.6-sol", "GPT-5.6 Sol"),
        ("Qwen/Qwen3.8-Max-0902", "Qwen 3.8 Max 0902"),
        ("zai-org/GLM-5.3", "GLM-5.3"),
        ("deepseek/deepseek-v4-pro", "DeepSeek V4 Pro (latest)"),
        ("xiaomi/mimo-v2.5-pro", "MiMo V2.5 Pro"),
    ] {
        let model = models
            .iter()
            .find(|model| model.upstream_model == identifier)
            .unwrap_or_else(|| panic!("the fixture model {identifier} must sync"));
        assert_eq!(
            model.display_name.as_deref(),
            Some(name),
            "the complete fixture name for {identifier} must stay byte-identical"
        );
    }

    let laguna = models
        .iter()
        .find(|model| model.upstream_model == "poolside/laguna-s-2.1-free")
        .expect("the laguna fixture model must sync");
    assert_eq!(
        laguna.display_name.as_deref(),
        Some("Laguna S 2.1 Free"),
        "the fixture's truncated laguna name must be completed"
    );
}

// ---------------------------------------------------------------------------
// AC-013 clause 3: template sync and restore write no runtime state
// ---------------------------------------------------------------------------

/// AC-013 clause 3: an auto-disabled mapping row retains its runtime state
/// (`auto_disabled`, counter, reason, timestamps) across a template sync.
/// Newly propagated rows arrive healthy; `ai_gateway_restore_provider_model`
/// produces a healthy rebuilt row as well. A regression that copies runtime
/// state from old to new rows on sync will fail this test.
#[test]
fn sync_does_not_rewrite_runtime_state_on_existing_rows_and_restores_healthy() {
    // Build a config with a template and a derived provider carrying one
    // auto-disabled mapping row.
    let previous = template_with_models(
        "tpl-sync-no-runtime",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![template_model("model-x", Some("Model X"), None, true)],
    );
    let mut config = GatewayConfig::default();
    seed_template(&mut config, previous.clone());

    let mut provider = bound_provider("p-sync-rt", "tpl-sync-no-runtime");
    // Set up the single mapping as auto-disabled with full runtime state.
    let mut disabled_mapping = mapping_for(&previous.models[0], &previous);
    disabled_mapping.auto_disabled = true;
    disabled_mapping.disabled_reason = Some("auth failure").map(str::to_string);
    disabled_mapping.disabled_at = Some(77777);
    disabled_mapping.consecutive_failures = 4;
    disabled_mapping.last_error_at = Some(77777);
    provider.mappings = vec![disabled_mapping];
    config.providers.push(provider);

    // ---- Sync: new source adds model-y (new) but keeps model-x (existing). ----
    let body = json!({
        "data": [
            {"id": "model-x", "name": "Source X Updated"},
            {"id": "model-y", "name": "Source Y"}
        ]
    })
    .to_string();

    let view = apply_template_sync_with(
        &mut config,
        "tpl-sync-no-runtime",
        |_t| Ok(body.clone()),
        |_next| Ok(()),
    )
    .expect("sync must succeed");

    // Verify template-level: model-x still carries the source display name
    // (which may be completed by the identifier suffix).
    let tpl_x = view
        .template
        .models
        .iter()
        .find(|m| m.upstream_model == "model-x")
        .expect("model-x must be in synced template");
    assert!(
        tpl_x
            .display_name
            .as_ref()
            .map(|n| n.contains("Source"))
            .unwrap_or(false),
        "AC-013-clause-3: template display_name must reflect the source (not retain old 'Model X')"
    );

    // Provider after sync: two mappings (model-x + model-y).
    let prov = config
        .providers
        .iter()
        .find(|p| p.id == "p-sync-rt")
        .expect("provider must exist");
    assert_eq!(
        prov.mappings.len(),
        2,
        "sync must add the new model-y mapping"
    );

    // Existing row (model-x): runtime state MUST be preserved.
    let x_map = find_mapping(prov, "model-x").expect("model-x mapping must exist");
    assert!(
        x_map.auto_disabled,
        "AC-013-clause-3: existing row must keep auto_disabled=true after sync"
    );
    assert_eq!(
        x_map.disabled_reason.as_deref(),
        Some("auth failure"),
        "disabled_reason must survive sync"
    );
    assert_eq!(x_map.disabled_at, Some(77777), "disabled_at must survive sync");
    assert_eq!(x_map.consecutive_failures, 4, "counter must survive sync");
    assert_eq!(x_map.last_error_at, Some(77777), "last_error_at must survive sync");

    // New row (model-y): must start completely healthy.
    let y_map = find_mapping(prov, "model-y").expect("model-y mapping must exist");
    assert!(
        !y_map.auto_disabled,
        "newly propagated mapping must have auto_disabled=false"
    );
    assert_eq!(y_map.consecutive_failures, 0, "new row starts with counter 0");
    assert_eq!(y_map.disabled_reason, None, "new row has no disabled_reason");
    assert_eq!(y_map.disabled_at, None, "new row has no disabled_at");
    assert_eq!(y_map.last_error_at, None, "new row has no last_error_at");

    // ---- Restore: ai_gateway_restore_provider_model rebuilds healthy. ----
    // First, add model-x to the ignored set so we can restore it.
    let prov = config.providers.iter_mut().find(|p| p.id == "p-sync-rt").expect("provider");
    prov.ignored_models.push("model-x".to_string());

    let restore_result = apply_restore_provider_model(
        &mut config,
        "p-sync-rt",
        "model-x",
        |_next| Ok(()),
    );
    // This should succeed because model-x IS in the synced template.
    assert!(
        restore_result.is_ok(),
        "restore of model-x (in template) must succeed: {restore_result:#?}"
    );

    // After restore, the mapping is rebuilt from template defaults via
    // `mapping_from_template`, which sets all runtime fields to their Default values.
    let prov_after = config.providers.iter().find(|p| p.id == "p-sync-rt").expect("provider after restore");
    let restored_x = find_mapping(prov_after, "model-x").expect("model-x restored");
    assert!(
        !restored_x.auto_disabled,
        "AC-013-clause-3: restored mapping must be healthy (auto_disabled=false)"
    );
    assert_eq!(
        restored_x.consecutive_failures, 0,
        "restored mapping starts with counter=0"
    );
    assert_eq!(
        restored_x.disabled_reason, None,
        "restored mapping has no disabled_reason"
    );
    assert_eq!(
        restored_x.disabled_at, None,
        "restored mapping has no disabled_at"
    );
    assert_eq!(
        restored_x.last_error_at, None,
        "restored mapping has no last_error_at"
    );
}

/// A template sync must never reset a derived provider's configured routing
/// weight: weight is a provider-local setting that templates neither carry
/// nor propagate, so it survives added, updated and retired models alike.
#[test]
fn sync_preserves_derived_provider_weight() {
    let previous = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![
            template_model("a", Some("A"), None, true),
            template_model("retired", Some("Retired"), None, true),
        ],
    );
    let mut config = GatewayConfig::default();
    config.provider_templates.push(ProviderTemplateState {
        template_id: "t".to_string(),
        template: Some(previous),
        synced_at: Some(1),
        source: Some(SYNC_URL.to_string()),
    });
    let mut provider = bound_provider("p", "t");
    provider.weight = 7;
    provider.mappings = vec![model_mapping("a"), model_mapping("retired")];
    config.providers.push(provider);

    let body = json!({"data": [{"id": "a", "name": "A"}, {"id": "b", "name": "B"}]}).to_string();
    apply_template_sync_with(&mut config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
        .expect("sync must succeed");

    let provider = config
        .providers
        .iter()
        .find(|p| p.id == "p")
        .expect("the bound provider must exist");
    assert_eq!(
        provider.weight, 7,
        "a template sync must preserve the derived provider's configured weight"
    );
    assert!(
        find_mapping(provider, "b").is_some(),
        "a newly synced model must still be added"
    );
    assert!(
        find_mapping(provider, "retired").is_none(),
        "a removed model's mapping must be deleted without touching the weight"
    );
    assert!(
        provider.ignored_models.iter().any(|id| id == "retired"),
        "the removed model must be recorded in the ignored set"
    );
}

// ---------------------------------------------------------------------------
// AC-006 / REQ-006: template-retirement transition Message Center warning
// ---------------------------------------------------------------------------

// The backend observability seam these tests drive is
// `crate::ai_gateway::templates::{ProviderRetirementNotice,
// apply_template_sync_with_notices, apply_template_sync_from_body}` plus
// `crate::ai_gateway::commands::{TEMPLATE_MAPPINGS_RETIRED_MESSAGE_INPUTS,
// record_template_mappings_retired_messages}`.

/// Snapshot the same-thread template-retirement message-input seam. The
/// `thread_local` persists across tests on one thread, so every test that uses
/// it clears it first.
fn recorded_template_retirement_inputs() -> Vec<crate::messages::MessageCreateInput> {
    crate::ai_gateway::commands::TEMPLATE_MAPPINGS_RETIRED_MESSAGE_INPUTS.with(
        |inputs: &RefCell<Vec<crate::messages::MessageCreateInput>>| inputs.borrow().clone(),
    )
}

/// Reset the same-thread template-retirement message-input seam.
fn clear_template_retirement_inputs() {
    crate::ai_gateway::commands::TEMPLATE_MAPPINGS_RETIRED_MESSAGE_INPUTS.with(
        |inputs: &RefCell<Vec<crate::messages::MessageCreateInput>>| inputs.borrow_mut().clear(),
    );
}

/// Run a test body under an isolated `HOME` so the message store and the
/// bilingual `localized` helper resolve against a fresh test home (whose default
/// language is Chinese).
fn with_isolated_messages_home<T>(name: &str, f: impl FnOnce() -> T) -> T {
    super::with_temp_home(name, |_home| f())
}

/// Seed the `t` template (`SYNC_URL`, Chat Completions) with `models` and return
/// the previous template so callers can derive mappings from it.
fn seed_sync_template(
    config: &mut GatewayConfig,
    models: Vec<ProviderTemplateModel>,
) -> ProviderTemplate {
    let template = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        models,
    );
    seed_template(config, template.clone());
    template
}

/// Build the mapping a bound provider carries for one model of `template`.
fn mapping_for_template_model(template: &ProviderTemplate, upstream_model: &str) -> ModelMapping {
    let model = template
        .models
        .iter()
        .find(|model| model.upstream_model == upstream_model)
        .unwrap_or_else(|| panic!("the template model {upstream_model} must exist"));
    mapping_for(model, template)
}

/// A bound provider with the given name carrying enabled mappings for `models`,
/// in the order given.
fn bound_provider_with_mappings(
    id: &str,
    name: &str,
    template: &ProviderTemplate,
    models: &[&str],
) -> GatewayUpstreamProvider {
    let mut provider = bound_provider(id, "t");
    provider.name = name.to_string();
    provider.mappings = models
        .iter()
        .map(|model| mapping_for_template_model(template, model))
        .collect();
    provider
}

/// Assert one notice matches the exact AC-006 retirement contract.
fn assert_retirement_notice(
    notice: &ProviderRetirementNotice,
    provider_id: &str,
    provider_name: &str,
    retired_models: &[&str],
) {
    assert_eq!(notice.provider_id, provider_id);
    assert_eq!(notice.provider_name, provider_name);
    let models: Vec<&str> = notice
        .retired_models
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(
        models.as_slice(),
        retired_models,
        "the retired models must follow configuration row order"
    );
}

/// Assert one recorded input matches the exact AC-006 message contract using
/// only literal values and the bilingual `localized` helper.
fn assert_template_retirement_input(
    input: &crate::messages::MessageCreateInput,
    provider_id: &str,
    provider_name: &str,
    models: &str,
) {
    assert_eq!(input.source, "ai_gateway");
    assert_eq!(input.category, "template_mappings_retired");
    assert_eq!(input.severity, "warning");
    assert_eq!(
        input.title,
        crate::messages::localized(
            "AI 网关模板映射已移除",
            "AI Gateway template mappings retired",
        )
    );
    let expected_summary = crate::messages::localized(
        &format!("服务商 {} 的映射已从模板移除：{}", provider_name, models),
        &format!(
            "Provider {} mappings removed from template: {}",
            provider_name, models
        ),
    );
    assert_eq!(input.summary.as_deref(), Some(expected_summary.as_str()));
    assert_eq!(
        input.detail.as_deref(),
        Some(models),
        "the retirement detail must list the same removed models as the summary"
    );
    let expected_dedupe_key = format!("ai_gateway_template_mappings_retired:{provider_id}");
    assert_eq!(
        input.dedupe_key.as_deref(),
        Some(expected_dedupe_key.as_str())
    );
    let target = input.target.as_ref().expect("the input must target a tab");
    assert_eq!(target.tab, "ai-gateway");
    assert_eq!(target.section, None);
    assert_eq!(target.entity_id.as_deref(), Some(provider_id));
}

/// Assert one persisted record matches the exact AC-006 message contract.
fn assert_template_retirement_record(
    record: &crate::messages::MessageRecord,
    provider_id: &str,
    provider_name: &str,
    models: &str,
) {
    assert_eq!(record.source, "ai_gateway");
    assert_eq!(record.category, "template_mappings_retired");
    assert_eq!(record.severity, "warning");
    assert_eq!(
        record.title,
        crate::messages::localized(
            "AI 网关模板映射已移除",
            "AI Gateway template mappings retired",
        )
    );
    let expected_summary = crate::messages::localized(
        &format!("服务商 {} 的映射已从模板移除：{}", provider_name, models),
        &format!(
            "Provider {} mappings removed from template: {}",
            provider_name, models
        ),
    );
    assert_eq!(record.summary.as_deref(), Some(expected_summary.as_str()));
    assert_eq!(
        record.detail.as_deref(),
        Some(models),
        "the persisted retirement detail must list the same removed models as the summary"
    );
    let expected_dedupe_key = format!("ai_gateway_template_mappings_retired:{provider_id}");
    assert_eq!(
        record.dedupe_key.as_deref(),
        Some(expected_dedupe_key.as_str())
    );
    let target = record.target.as_ref().expect("the entry must target a tab");
    assert_eq!(target.tab, "ai-gateway");
    assert_eq!(target.section, None);
    assert_eq!(target.entity_id.as_deref(), Some(provider_id));
}

/// Replay captured retirement inputs through the real message store, returning
/// the persisted records so a caller can assert dedupe/merge behavior.
fn persist_template_retirement_messages(
    inputs: &[crate::messages::MessageCreateInput],
) -> Vec<crate::messages::MessageRecord> {
    let app = tauri::test::mock_app();
    let handle = app.handle();
    for input in inputs {
        crate::messages::create_message_with_app(handle, input.clone())
            .expect("the captured retirement input must persist");
    }
    crate::messages::list_messages_with_app(handle).expect("list messages")
}

/// AC-006 / REQ-006: a successful sync that drops two models from two bound
/// providers records exactly one notice per affected provider (config order,
/// each listing both newly retired models) and one warning Message Center entry
/// per provider; an unbound provider carrying the same mappings stays
/// noticed-free and untouched.
#[test]
fn ac006_successful_sync_records_one_retirement_message_per_affected_provider() {
    clear_template_retirement_inputs();
    with_isolated_messages_home("ac006-success", || {
        let mut config = GatewayConfig::default();
        let template = seed_sync_template(
            &mut config,
            vec![
                template_model("m1", Some("M1"), None, true),
                template_model("m2", Some("M2"), None, true),
                template_model("m3", Some("M3"), None, true),
            ],
        );

        for (id, name) in [("p1", "Provider One"), ("p2", "Provider Two")] {
            config.providers.push(bound_provider_with_mappings(
                id,
                name,
                &template,
                &["m1", "m2", "m3"],
            ));
        }

        // An unbound provider (no `template_id`) carries the same mappings and
        // must stay noticed-free and byte-for-byte untouched.
        let mut unbound = bound_provider_with_mappings(
            "p3",
            "Unbound Provider",
            &template,
            &["m1", "m2"],
        );
        unbound.template_id = None;
        config.providers.push(unbound);
        let p3_before = serde_json::to_value(&config.providers[2]).expect("encode p3 before");

        let body = json!({"data": [{"id": "m3", "name": "M3"}]}).to_string();
        let (_view, notices) = apply_template_sync_with_notices(
            &mut config,
            "t",
            |_t| Ok(body.clone()),
            |_n| Ok(()),
        )
        .expect("the sync must succeed");

        assert_eq!(notices.len(), 2, "exactly one notice per affected provider");
        assert_retirement_notice(&notices[0], "p1", "Provider One", &["m1", "m2"]);
        assert_retirement_notice(&notices[1], "p2", "Provider Two", &["m1", "m2"]);

        for id in ["p1", "p2"] {
            let provider = config
                .providers
                .iter()
                .find(|provider| provider.id == id)
                .unwrap_or_else(|| panic!("provider {id} must exist"));
            for model in ["m1", "m2"] {
                assert!(
                    find_mapping(provider, model).is_none(),
                    "provider {id}: mapping {model} must be deleted by the sync"
                );
            }
            assert!(
                find_mapping(provider, "m3").expect("m3").enabled,
                "provider {id}: the surviving mapping must stay enabled"
            );
            assert_eq!(
                provider.ignored_models,
                vec!["m1".to_string(), "m2".to_string()],
                "provider {id}: each removed model must be ignored once in mapping row order"
            );
        }

        assert_eq!(
            p3_before,
            serde_json::to_value(&config.providers[2]).expect("encode p3 after"),
            "an unbound provider must be byte-for-byte untouched"
        );

        record_template_mappings_retired_messages(None, &notices);
        let inputs = recorded_template_retirement_inputs();
        assert_eq!(inputs.len(), 2, "one input per affected provider");
        assert_template_retirement_input(&inputs[0], "p1", "Provider One", "m1, m2");
        assert_template_retirement_input(&inputs[1], "p2", "Provider Two", "m1, m2");
        assert_ne!(
            inputs[0].dedupe_key, inputs[1].dedupe_key,
            "each provider must carry a distinct dedupe key"
        );
        assert_ne!(
            inputs[0]
                .target
                .as_ref()
                .and_then(|target| target.entity_id.clone()),
            inputs[1]
                .target
                .as_ref()
                .and_then(|target| target.entity_id.clone()),
            "each provider must be its own target entity"
        );

        let records = persist_template_retirement_messages(&inputs);
        assert_eq!(records.len(), 2, "one store entry per affected provider");
        let p1_record = records
            .iter()
            .find(|record| {
                record.dedupe_key.as_deref()
                    == Some("ai_gateway_template_mappings_retired:p1")
            })
            .expect("the p1 retirement entry must exist");
        assert_template_retirement_record(p1_record, "p1", "Provider One", "m1, m2");
        let p2_record = records
            .iter()
            .find(|record| {
                record.dedupe_key.as_deref()
                    == Some("ai_gateway_template_mappings_retired:p2")
            })
            .expect("the p2 retirement entry must exist");
        assert_template_retirement_record(p2_record, "p2", "Provider Two", "m1, m2");

        for record in &records {
            let text = format!(
                "{} {}",
                record.summary.as_deref().unwrap_or(""),
                record.detail.as_deref().unwrap_or("")
            );
            assert!(
                !text.contains("m3"),
                "no retirement entry may mention the surviving model: {text}"
            );
        }
    });
}

/// AC-006 / REQ-006: a second retirement inside the store's one-hour dedupe
/// window for the same provider merges into the first entry, increments
/// `occurrences` and refreshes the summary and detail to the models the
/// triggering sync deleted (only the mappings removed by the second sync).
#[test]
fn ac006_second_sync_merges_retirement_message_inside_dedupe_window() {
    clear_template_retirement_inputs();
    with_isolated_messages_home("ac006-merge", || {
        let mut config = GatewayConfig::default();
        let template = seed_sync_template(
            &mut config,
            vec![
                template_model("m1", Some("M1"), None, true),
                template_model("m2", Some("M2"), None, true),
                template_model("m3", Some("M3"), None, true),
            ],
        );
        config.providers.push(bound_provider_with_mappings(
            "p1",
            "Provider One",
            &template,
            &["m1", "m2", "m3"],
        ));

        let first_body = json!({"data": [{"id": "m2"}, {"id": "m3"}]}).to_string();
        let (_view, first_notices) = apply_template_sync_with_notices(
            &mut config,
            "t",
            |_t| Ok(first_body.clone()),
            |_n| Ok(()),
        )
        .expect("the first sync must succeed");
        assert_eq!(first_notices.len(), 1);
        assert_retirement_notice(&first_notices[0], "p1", "Provider One", &["m1"]);
        record_template_mappings_retired_messages(None, &first_notices);

        let second_body = json!({"data": [{"id": "m3"}]}).to_string();
        let (_view, second_notices) = apply_template_sync_with_notices(
            &mut config,
            "t",
            |_t| Ok(second_body.clone()),
            |_n| Ok(()),
        )
        .expect("the second sync must succeed");
        assert_eq!(second_notices.len(), 1);
        // The second sync only removes m2 (m1 was already deleted and ignored by
        // the first sync, so its mapping is gone).
        assert_retirement_notice(&second_notices[0], "p1", "Provider One", &["m2"]);
        record_template_mappings_retired_messages(None, &second_notices);

        let inputs = recorded_template_retirement_inputs();
        assert_eq!(inputs.len(), 2, "both transitions must be recorded");
        let records = persist_template_retirement_messages(&inputs);
        assert_eq!(
            records.len(),
            1,
            "both transitions must merge into one entry inside the dedupe window"
        );
        let record = &records[0];
        assert_eq!(
            record.occurrences, 2,
            "the merge must increment the occurrence count"
        );
        assert_eq!(
            record.dedupe_key.as_deref(),
            Some("ai_gateway_template_mappings_retired:p1")
        );
        let expected_summary = crate::messages::localized(
            "服务商 Provider One 的映射已从模板移除：m2",
            "Provider Provider One mappings removed from template: m2",
        );
        assert_eq!(
            record.summary.as_deref(),
            Some(expected_summary.as_str()),
            "the merged summary must reflect the second sync's removed models"
        );
        assert_eq!(
            record.detail.as_deref(),
            Some("m2"),
            "the merged detail must list the second sync's removed models"
        );
    });
}

/// AC-006 / REQ-006: a persistence failure returns an error, leaves the
/// in-memory configuration unchanged and lets no notice escape; the seam and the
/// messages store stay empty.
#[test]
fn ac006_failed_sync_returns_err_and_no_notice_escapes() {
    clear_template_retirement_inputs();
    with_isolated_messages_home("ac006-failed", || {
        let mut config = GatewayConfig::default();
        let template = seed_sync_template(
            &mut config,
            vec![
                template_model("m1", Some("M1"), None, true),
                template_model("m2", Some("M2"), None, true),
                template_model("m3", Some("M3"), None, true),
            ],
        );
        let mut provider = bound_provider_with_mappings(
            "p1",
            "Provider One",
            &template,
            &["m1", "m2", "m3"],
        );
        // Seed state a leaked staged deletion would change so the whole-config
        // equality below cannot pass vacuously for `default_model` and
        // `model_prices`: the sync body lists only m3, so m2 is a removed model.
        provider.default_model = Some("m2".to_string());
        config.providers.push(provider);
        config.model_prices = vec![
            // The affected provider's row for the removed model.
            price_row("p1", "m2"),
            // Another provider's row for the same removed model must also stay.
            price_row("p2", "m2"),
        ];
        let before = serde_json::to_value(&config).expect("encode before");

        let body = json!({"data": [{"id": "m3"}]}).to_string();
        let result = apply_template_sync_with_notices(
            &mut config,
            "t",
            |_t| Ok(body.clone()),
            |_n| Err("disk full".to_string()),
        );
        let error = match result {
            Ok(_) => panic!("a failed persist must fail the sync"),
            Err(error) => error,
        };
        assert!(
            error.contains("disk full"),
            "the persist reason must surface: {error}"
        );
        assert_eq!(
            before,
            serde_json::to_value(&config).expect("encode after"),
            "a failed persist must leave the in-memory config untouched"
        );
        assert!(
            recorded_template_retirement_inputs().is_empty(),
            "no notice may escape a failed sync"
        );
        let records = persist_template_retirement_messages(&[]);
        assert!(
            records.is_empty(),
            "the messages store must stay empty for a failed sync"
        );
    });
}

/// AC-006 / REQ-006: a template with no bound provider returns no notice and
/// records nothing; the production `apply_template_sync_from_body` path pins the
/// tuple return.
#[test]
fn ac006_template_without_bound_provider_records_nothing() {
    clear_template_retirement_inputs();
    with_isolated_messages_home("ac006-unbound", || {
        let mut config = GatewayConfig::default();
        seed_sync_template(
            &mut config,
            vec![
                template_model("m1", Some("M1"), None, true),
                template_model("m2", Some("M2"), None, true),
                template_model("m3", Some("M3"), None, true),
            ],
        );

        let body = json!({"data": [{"id": "m3"}]}).to_string();
        let (view, notices) = apply_template_sync_from_body(&mut config, "t", &body)
            .expect("the sync must succeed");
        let ids: Vec<&str> = view
            .template
            .models
            .iter()
            .map(|model| model.upstream_model.as_str())
            .collect();
        assert_eq!(ids, vec!["m3"], "the template list must be replaced");
        assert!(
            notices.is_empty(),
            "a template with no bound provider must return no notice"
        );

        record_template_mappings_retired_messages(None, &notices);
        assert!(
            recorded_template_retirement_inputs().is_empty(),
            "an empty notice list must record no input"
        );
        let records = persist_template_retirement_messages(&[]);
        assert!(
            records.is_empty(),
            "the messages store must stay empty when nothing retires"
        );
    });
}

/// AC-006 / REQ-006: (a) a provider whose mappings all remain in the new
/// template produces no notice; (b) a provider whose only removed-model mapping
/// was already disabled before the sync still produces exactly one notice
/// listing the removed model and deletes the row.
#[test]
fn ac006_no_removal_records_nothing_and_disabled_legacy_row_is_reported() {
    clear_template_retirement_inputs();
    with_isolated_messages_home("ac006-no-retire", || {
        // (a) Every mapping stays in the new template.
        {
            let mut config = GatewayConfig::default();
            let template = seed_sync_template(
                &mut config,
                vec![
                    template_model("m1", Some("M1"), None, true),
                    template_model("m2", Some("M2"), None, true),
                    template_model("m3", Some("M3"), None, true),
                ],
            );
            config.providers.push(bound_provider_with_mappings(
                "p1",
                "Provider One",
                &template,
                &["m1", "m2", "m3"],
            ));
            // Existing ignored/price/default state must survive a sync with an
            // empty deletion set.
            {
                let provider = config
                    .providers
                    .last_mut()
                    .expect("the bound provider must exist");
                provider.ignored_models = vec!["kept-ignored".to_string()];
                provider.default_model = Some("m1".to_string());
            }
            config.model_prices = vec![price_row("p1", "m1")];
            let ignored_before = config.providers[0].ignored_models.clone();
            let prices_before = config.model_prices.clone();

            let body = json!({"data": [
                {"id": "m1", "name": "M1"},
                {"id": "m2", "name": "M2"},
                {"id": "m3", "name": "M3"}
            ]})
            .to_string();
            let (_view, notices) = apply_template_sync_with_notices(
                &mut config,
                "t",
                |_t| Ok(body.clone()),
                |_n| Ok(()),
            )
            .expect("the sync must succeed");
            assert!(
                notices.is_empty(),
                "a provider whose mappings all survive must produce no notice"
            );
            let provider = config
                .providers
                .iter()
                .find(|provider| provider.id == "p1")
                .expect("the bound provider must exist");
            assert_eq!(
                provider.ignored_models, ignored_before,
                "an empty deletion set must not write the ignored set"
            );
            assert_eq!(
                provider.default_model.as_deref(),
                Some("m1"),
                "an empty deletion set must not clear a kept default_model"
            );
            assert_eq!(
                config.model_prices, prices_before,
                "an empty deletion set must not change a price row"
            );
            record_template_mappings_retired_messages(None, &notices);
            assert!(
                recorded_template_retirement_inputs().is_empty(),
                "no surviving provider may record a message"
            );
        }

        // (b) The only removed-model mapping was already disabled before the sync.
        {
            let mut config = GatewayConfig::default();
            let template = seed_sync_template(
                &mut config,
                vec![
                    template_model("m1", Some("M1"), None, true),
                    template_model("m2", Some("M2"), None, true),
                ],
            );
            let mut provider = bound_provider_with_mappings(
                "p2",
                "Provider Two",
                &template,
                &["m1", "m2"],
            );
            provider
                .mappings
                .iter_mut()
                .find(|mapping| mapping.upstream_model == "m2")
                .expect("mapping m2")
                .enabled = false;
            config.providers.push(provider);

            let body = json!({"data": [{"id": "m1", "name": "M1"}]}).to_string();
            let (_view, notices) = apply_template_sync_with_notices(
                &mut config,
                "t",
                |_t| Ok(body.clone()),
                |_n| Ok(()),
            )
            .expect("the sync must succeed");
            assert_eq!(
                notices.len(),
                1,
                "an already-disabled removed mapping still reports one removal"
            );
            assert_retirement_notice(&notices[0], "p2", "Provider Two", &["m2"]);
            let provider = config
                .providers
                .iter()
                .find(|provider| provider.id == "p2")
                .expect("the bound provider must exist");
            assert!(
                find_mapping(provider, "m2").is_none(),
                "an already-disabled removed mapping must be deleted"
            );
            assert!(
                find_mapping(provider, "m1").expect("m1").enabled,
                "a surviving mapping must stay enabled"
            );
            record_template_mappings_retired_messages(None, &notices);
            let inputs = recorded_template_retirement_inputs();
            assert_eq!(inputs.len(), 1, "one input for the one affected provider");
            assert_template_retirement_input(&inputs[0], "p2", "Provider Two", "m2");
        }
    });
}

/// AC-006 / REQ-006: the notice's `retired_models` follow the configuration row
/// order of the mappings newly disabled in this sync, and the summary lists them
/// in that same order.
#[test]
fn ac006_retired_models_follow_configuration_row_order() {
    clear_template_retirement_inputs();
    with_isolated_messages_home("ac006-row-order", || {
        let mut config = GatewayConfig::default();
        let template = seed_sync_template(
            &mut config,
            vec![
                template_model("m1", Some("M1"), None, true),
                template_model("m2", Some("M2"), None, true),
                template_model("m3", Some("M3"), None, true),
            ],
        );
        // Configuration row order is m2 then m1; both leave the template.
        config.providers.push(bound_provider_with_mappings(
            "p1",
            "Provider One",
            &template,
            &["m2", "m1", "m3"],
        ));

        let body = json!({"data": [{"id": "m3", "name": "M3"}]}).to_string();
        let (_view, notices) = apply_template_sync_with_notices(
            &mut config,
            "t",
            |_t| Ok(body.clone()),
            |_n| Ok(()),
        )
        .expect("the sync must succeed");
        assert_eq!(notices.len(), 1);
        assert_retirement_notice(&notices[0], "p1", "Provider One", &["m2", "m1"]);

        record_template_mappings_retired_messages(None, &notices);
        let inputs = recorded_template_retirement_inputs();
        assert_eq!(inputs.len(), 1);
        assert_template_retirement_input(&inputs[0], "p1", "Provider One", "m2, m1");
    });
}

// ---------------------------------------------------------------------------
// REQ-007 / AC-007 (Step 7): explicit values survive, no implicit guessing
// ---------------------------------------------------------------------------

/// REQ-007 / AC-007: an ordinary unrelated save plus a config read must not
/// fabricate values. Two providers share the upstream name `gpt-5.4` (a name
/// the implicit effort heuristic recognizes). Provider A stores explicit
/// reasoning efforts and an explicit scoped price row; provider B is
/// user-cleared (empty effort list, no price row). Changing only B's name and
/// weight must not guess B's efforts, must not create price rows for B, and
/// must not let the template model for the shared name borrow A's local model
/// name, effort list or price row. A's explicit values survive exactly.
#[test]
fn ac007_unrelated_save_keeps_explicit_values_and_does_not_guess() {
    super::with_temp_home("ac007-explicit-values", |_home| {
        let provider_a = GatewayUpstreamProvider {
            id: "p-a".to_string(),
            name: "Provider A".to_string(),
            base_url: "https://a.example.com/v1".to_string(),
            mappings: vec![ModelMapping {
                local_model: "a-local".to_string(),
                upstream_model: "gpt-5.4".to_string(),
                reasoning_efforts: vec!["low".to_string(), "high".to_string()],
                ..ModelMapping::default()
            }],
            ..GatewayUpstreamProvider::default()
        };
        let provider_b = GatewayUpstreamProvider {
            id: "p-b".to_string(),
            name: "Provider B".to_string(),
            base_url: "https://b.example.com/v1".to_string(),
            weight: 5,
            mappings: vec![ModelMapping {
                local_model: "b-local".to_string(),
                upstream_model: "gpt-5.4".to_string(),
                reasoning_efforts: Vec::new(),
                ..ModelMapping::default()
            }],
            ..GatewayUpstreamProvider::default()
        };

        let mut config = GatewayConfig::default();
        config.providers.push(provider_a);
        config.providers.push(provider_b.clone());
        config.model_prices.push(price_row("p-a", "gpt-5.4"));
        seed_template(
            &mut config,
            template_with_models(
                "tpl",
                None,
                UpstreamProtocol::ChatCompletions,
                vec![template_model("gpt-5.4", None, None, true)],
            ),
        );
        crate::ai_gateway::storage::write_config(&config).expect("seed the explicit config");

        // Ordinary unrelated save: only provider B's name and weight change.
        let mut renamed = provider_b;
        renamed.name = "Provider B Renamed".to_string();
        renamed.weight = 7;
        crate::ai_gateway::commands::ai_gateway_upsert_provider(renamed, None)
            .expect("an unrelated provider save must succeed");

        let after =
            crate::ai_gateway::commands::ai_gateway_get_config().expect("read the config back");

        // Explicit stored values survive exactly.
        let saved_a = after
            .providers
            .iter()
            .find(|provider| provider.id == "p-a")
            .expect("provider A must remain");
        let mapping_a = find_mapping(saved_a, "gpt-5.4").expect("A's shared mapping");
        assert_eq!(
            mapping_a.reasoning_efforts,
            vec!["low".to_string(), "high".to_string()],
            "A's explicit reasoning efforts must survive exactly"
        );

        // A user-cleared empty effort list is not a missing default to guess.
        let saved_b = after
            .providers
            .iter()
            .find(|provider| provider.id == "p-b")
            .expect("provider B must remain");
        let mapping_b = find_mapping(saved_b, "gpt-5.4").expect("B's shared mapping");
        assert!(
            mapping_b.reasoning_efforts.is_empty(),
            "a user-cleared empty effort list must stay empty, not guessed: {:?}",
            mapping_b.reasoning_efforts
        );

        // An unrelated save must not fabricate provider-scoped price rows.
        assert!(
            after
                .model_prices
                .iter()
                .all(|row| row.provider_id.as_deref() != Some("p-b")),
            "an unrelated provider save must not create price rows for B: {:?}",
            after.model_prices
        );

        // The template model must not borrow a value from an unrelated provider.
        let state = after
            .provider_templates
            .iter()
            .find(|state| state.template_id == "tpl")
            .expect("the template state must remain");
        let model = state
            .template
            .as_ref()
            .expect("the template snapshot must remain")
            .models
            .iter()
            .find(|model| model.upstream_model == "gpt-5.4")
            .expect("the template model for the shared name");
        assert_eq!(
            model.local_model, None,
            "a template model must not borrow another provider's local model name"
        );
        assert!(
            model.reasoning_efforts.is_empty(),
            "a template model must not borrow another provider's reasoning efforts: {:?}",
            model.reasoning_efforts
        );
        assert_eq!(
            model.input, 0.0,
            "a template model must not borrow another provider's price row"
        );
        assert_eq!(
            model.output, 0.0,
            "a template model must not borrow another provider's price row"
        );
    });
}

// ---------------------------------------------------------------------------
// REQ-002/AC-002: additions-only `template_sync` message (S-2)
//
// The real sync path (`execute_template_sync`) fetches the model list from the
// template's `models_url` through a local mock upstream. These tests read the
// backend `TEMPLATE_SYNC_MESSAGE_INPUTS` test seam (cleared first) plus the
// public persisted configuration outcome; they never inspect implementation
// shape.
// ---------------------------------------------------------------------------

/// Snapshot the same-thread additions-only `template_sync` message-input seam.
fn recorded_template_sync_inputs() -> Vec<crate::messages::MessageCreateInput> {
    TEMPLATE_SYNC_MESSAGE_INPUTS.with(
        |inputs: &RefCell<Vec<crate::messages::MessageCreateInput>>| inputs.borrow().clone(),
    )
}

/// Clear the additions-only `template_sync` message-input seam.
fn clear_template_sync_inputs() {
    TEMPLATE_SYNC_MESSAGE_INPUTS.with(
        |inputs: &RefCell<Vec<crate::messages::MessageCreateInput>>| inputs.borrow_mut().clear(),
    );
}

/// Assert one recorded input matches the exact additions-only message contract.
fn assert_template_sync_addition_input(
    input: &crate::messages::MessageCreateInput,
    template_name: &str,
    provider_count: usize,
    added_count: usize,
    detail_lines: &[String],
) {
    assert_eq!(input.source, "ai_gateway");
    assert_eq!(input.category, "template_sync");
    assert_eq!(input.severity, "info");
    assert_eq!(
        input.title,
        crate::messages::localized(
            &format!("服务商模板 {template_name} 模型已变更"),
            &format!("Provider template {template_name} models changed"),
        )
    );
    let expected_summary = format!(
        "{}; {}",
        crate::messages::localized(
            &format!("{provider_count} 个服务商受影响"),
            &format!("{provider_count} provider(s) affected"),
        ),
        crate::messages::localized(
            &format!("新增 {added_count}"),
            &format!("{added_count} added"),
        ),
    );
    assert_eq!(input.summary.as_deref(), Some(expected_summary.as_str()));
    assert_eq!(
        input.detail.as_deref(),
        Some(detail_lines.join("\n").as_str())
    );
    let target = input.target.as_ref().expect("the input must target a tab");
    assert_eq!(target.tab, "ai-gateway");
    assert_eq!(target.section, None);
    assert_eq!(target.entity_id, None);
}

/// One localized provider detail line exactly as the production helper builds it.
fn addition_detail_line(provider_name: &str, models: &str) -> String {
    crate::messages::localized(
        &format!("{provider_name}：{models}"),
        &format!("{provider_name}: {models}"),
    )
}

/// Persist a freshly seeded config so the real sync path reads it back.
fn seed_durable_config(config: &GatewayConfig) {
    crate::ai_gateway::storage::write_config(config).expect("seed the durable gateway config");
}

/// Seed template `t` with `models` (its `models_url` is `url`) and return it.
fn durable_template(url: &str, models: Vec<ProviderTemplateModel>) -> ProviderTemplate {
    template_with_models(
        "t",
        Some(url),
        UpstreamProtocol::ChatCompletions,
        models,
    )
}

/// AC-002 / REQ-002: a real sync that adds a model mapping records exactly one
/// `template_sync` info message carrying the addition payload; the persisted
/// configuration also gains the mapping.
#[tokio::test]
async fn template_sync_records_exactly_one_addition_message_for_added_mappings() {
    clear_template_sync_inputs();
    clear_template_retirement_inputs();
    let _home = super::temp_home("template-sync-addition");
    let (url, _log) = super::spawn_mock_upstream(|_| {
        super::MockReply::Json(
            200,
            json!({"data": [{"id": "m1", "name": "M1"}, {"id": "m2", "name": "M2"}]}),
        )
    })
    .await;

    let initial_template =
        durable_template(&url, vec![template_model("m1", Some("M1"), None, true)]);
    let mut config = GatewayConfig::default();
    seed_template(&mut config, initial_template.clone());
    let mut provider = bound_provider("p1", "t");
    provider.name = "Provider One".to_string();
    provider.mappings = vec![mapping_for_template_model(&initial_template, "m1")];
    config.providers.push(provider);
    seed_durable_config(&config);

    let view = execute_template_sync(None, "t")
        .await
        .expect("the real sync must succeed");
    assert!(
        view.template
            .models
            .iter()
            .any(|model| model.upstream_model == "m2"),
        "the sync must publish the newly fetched model"
    );

    let persisted = crate::ai_gateway::storage::read_config().expect("read the persisted config");
    let provider = persisted
        .providers
        .iter()
        .find(|provider| provider.id == "p1")
        .expect("the bound provider must remain");
    assert!(
        provider
            .mappings
            .iter()
            .any(|mapping| mapping.upstream_model == "m2"),
        "the persisted provider must gain the new mapping"
    );

    let inputs = recorded_template_sync_inputs();
    assert_eq!(
        inputs.len(),
        1,
        "an additions-only sync must record exactly one message input"
    );
    assert_template_sync_addition_input(
        &inputs[0],
        "Test Template",
        1,
        1,
        &[addition_detail_line("Provider One", "m2")],
    );
    assert!(
        recorded_template_retirement_inputs().is_empty(),
        "an additions-only sync must not record a retirement message"
    );
}

/// AC-002 / REQ-002: a retirement-only sync (removes a mapping, adds none)
/// records no `template_sync` addition message even though the qualifying
/// retirement message is produced.
#[tokio::test]
async fn template_sync_retirement_only_records_no_addition_message() {
    clear_template_sync_inputs();
    clear_template_retirement_inputs();
    let _home = super::temp_home("template-sync-retirement-only");
    let (url, _log) = super::spawn_mock_upstream(|_| {
        super::MockReply::Json(200, json!({"data": [{"id": "m1", "name": "M1"}]}))
    })
    .await;

    let initial_template = durable_template(
        &url,
        vec![
            template_model("m1", Some("M1"), None, true),
            template_model("m2", Some("M2"), None, true),
        ],
    );
    let mut config = GatewayConfig::default();
    seed_template(&mut config, initial_template.clone());
    let mut provider = bound_provider("p1", "t");
    provider.name = "Provider One".to_string();
    provider.mappings = vec![
        mapping_for_template_model(&initial_template, "m1"),
        mapping_for_template_model(&initial_template, "m2"),
    ];
    config.providers.push(provider);
    seed_durable_config(&config);

    let view = execute_template_sync(None, "t")
        .await
        .expect("the retirement-only sync must succeed");
    assert!(
        view.template
            .models
            .iter()
            .all(|model| model.upstream_model != "m2"),
        "the sync must drop the retired model"
    );

    assert!(
        recorded_template_sync_inputs().is_empty(),
        "a retirement-only sync must not record an addition message"
    );
    assert_eq!(
        recorded_template_retirement_inputs().len(),
        1,
        "the qualifying retirement message must still be produced"
    );
}

/// AC-002 / REQ-002: a no-change sync records neither an addition nor a
/// retirement message.
#[tokio::test]
async fn template_sync_no_change_records_no_addition_message() {
    clear_template_sync_inputs();
    clear_template_retirement_inputs();
    let _home = super::temp_home("template-sync-no-change");
    let (url, _log) = super::spawn_mock_upstream(|_| {
        super::MockReply::Json(200, json!({"data": [{"id": "m1", "name": "M1"}]}))
    })
    .await;

    let initial_template =
        durable_template(&url, vec![template_model("m1", Some("M1"), None, true)]);
    let mut config = GatewayConfig::default();
    seed_template(&mut config, initial_template.clone());
    let mut provider = bound_provider("p1", "t");
    provider.name = "Provider One".to_string();
    provider.mappings = vec![mapping_for_template_model(&initial_template, "m1")];
    config.providers.push(provider);
    seed_durable_config(&config);

    execute_template_sync(None, "t")
        .await
        .expect("the no-change sync must succeed");

    assert!(
        recorded_template_sync_inputs().is_empty(),
        "a no-change sync must not record an addition message"
    );
    assert!(
        recorded_template_retirement_inputs().is_empty(),
        "a no-change sync must not record a retirement message"
    );
}

/// AC-002 / REQ-002: additions across multiple bound providers aggregate into
/// exactly one message listing each provider's added models in configuration
/// order.
#[tokio::test]
async fn template_sync_multi_provider_additions_aggregate_in_one_message() {
    clear_template_sync_inputs();
    clear_template_retirement_inputs();
    let _home = super::temp_home("template-sync-multi-provider");
    let (url, _log) = super::spawn_mock_upstream(|_| {
        super::MockReply::Json(
            200,
            json!({"data": [{"id": "m1", "name": "M1"}, {"id": "m2", "name": "M2"}]}),
        )
    })
    .await;

    let initial_template =
        durable_template(&url, vec![template_model("m1", Some("M1"), None, true)]);
    let mut config = GatewayConfig::default();
    seed_template(&mut config, initial_template.clone());
    for (id, name) in [("p1", "Provider One"), ("p2", "Provider Two")] {
        let mut provider = bound_provider(id, "t");
        provider.name = name.to_string();
        provider.mappings = vec![mapping_for_template_model(&initial_template, "m1")];
        config.providers.push(provider);
    }
    seed_durable_config(&config);

    execute_template_sync(None, "t")
        .await
        .expect("the multi-provider sync must succeed");

    let inputs = recorded_template_sync_inputs();
    assert_eq!(
        inputs.len(),
        1,
        "both providers' additions must aggregate in one message input"
    );
    assert_template_sync_addition_input(
        &inputs[0],
        "Test Template",
        2,
        2,
        &[
            addition_detail_line("Provider One", "m2"),
            addition_detail_line("Provider Two", "m2"),
        ],
    );
}

// ===========================================================================
// 20261010-provider-template-bound-strategies — REQ-001..REQ-004.
//
// The template strategy wire contract: a template persists `sync_strategy`
// (`generic` | `opencode_go`), `quota_strategy` (`none` | `commandcode` |
// `opencode_go`) and `error_strategy` (`generic`). Missing values default to
// generic/none/generic, stored snapshot payloads tolerate unknown values and
// resolve to those defaults, and a new save with an invalid value is rejected.
// The built-in catalog includes CommandCode, OpenCode Go and OpenCode Zen Free; provider upsert
// validates `template_id` (bind/rebind, `null` unbind, unknown/deleted reject).
// ===========================================================================

fn template_strategy_value(template: &ProviderTemplate) -> Value {
    serde_json::to_value(template).expect("a provider template must serialize")
}

/// AC-001: the closed strategy values round-trip, a missing value defaults to
/// generic/none/generic, and a stored snapshot payload with unknown values
/// tolerates them to those defaults instead of failing the parse.
#[test]
fn template_strategy_fields_are_closed_with_tolerant_defaults_on_read() {
    let snapshot = r#"[
        {
            "id": "valid",
            "name": "Valid",
            "base_url": "https://valid.example.com/v1",
            "sync_strategy": "opencode_go",
            "quota_strategy": "commandcode",
            "error_strategy": "generic",
            "transport_strategy": "opencode_zen_sidecar"
        },
        {
            "id": "missing",
            "name": "Missing",
            "base_url": "https://missing.example.com/v1"
        },
        {
            "id": "unknown",
            "name": "Unknown",
            "base_url": "https://unknown.example.com/v1",
            "sync_strategy": "not_a_strategy",
            "quota_strategy": "not_a_strategy",
            "error_strategy": "not_a_strategy",
            "transport_strategy": "not_a_strategy"
        }
    ]"#;
    let templates = parse_template_snapshot(snapshot).expect("the snapshot must parse");
    let values: Vec<Value> = templates.iter().map(template_strategy_value).collect();

    assert_eq!(values[0]["sync_strategy"], json!("opencode_go"));
    assert_eq!(values[0]["quota_strategy"], json!("commandcode"));
    assert_eq!(values[0]["error_strategy"], json!("generic"));
    assert_eq!(values[0]["transport_strategy"], json!("opencode_zen_sidecar"));

    for (index, label) in [(1usize, "a missing"), (2usize, "an unknown")] {
        assert_eq!(
            values[index]["sync_strategy"],
            json!("generic"),
            "{label} sync strategy must default to generic"
        );
        assert_eq!(
            values[index]["quota_strategy"],
            json!("none"),
            "{label} quota strategy must default to none"
        );
        assert_eq!(
            values[index]["error_strategy"],
            json!("generic"),
            "{label} error strategy must default to generic"
        );
        assert_eq!(
            values[index]["transport_strategy"],
            json!("direct"),
            "{label} transport strategy must default to direct"
        );
    }
}

/// AC-001: a new save carrying an unknown strategy value is rejected by the
/// typed template boundary, while every valid closed value is accepted.
#[test]
fn provider_template_new_save_rejects_an_unknown_strategy_value() {
    for field in ["sync_strategy", "quota_strategy", "error_strategy", "transport_strategy"] {
        let mut object = json!({
            "id": "t",
            "name": "T",
            "base_url": "https://t.example.com/v1",
        });
        object[field] = json!("not_a_strategy");
        let parsed: Result<ProviderTemplate, _> = serde_json::from_value(object);
        assert!(
            parsed.is_err(),
            "a new save of an invalid {field} must be rejected"
        );
    }

    let accepted: Result<ProviderTemplate, _> = serde_json::from_value(json!({
        "id": "t",
        "name": "T",
        "base_url": "https://t.example.com/v1",
        "sync_strategy": "opencode_go",
        "quota_strategy": "opencode_go",
        "error_strategy": "generic",
        "transport_strategy": "opencode_zen_sidecar",
    }));
    assert!(
        accepted.is_ok(),
        "every valid closed strategy value must be accepted"
    );
}

/// AC-001: valid strategy values survive an upsert and reload.
#[test]
fn valid_template_strategy_values_survive_upsert_and_reload() {
    let template: ProviderTemplate = serde_json::from_value(json!({
        "id": "custom-policy",
        "name": "Custom Policy",
        "base_url": "https://custom.example.com/v1",
        "sync_strategy": "opencode_go",
        "quota_strategy": "commandcode",
        "error_strategy": "generic",
        "transport_strategy": "opencode_zen_sidecar",
    }))
    .expect("the strategy fixture must deserialize");

    let mut config = GatewayConfig::default();
    let views = apply_upsert_provider_template(&mut config, template, |_| Ok(()))
        .expect("the template upsert must succeed");
    let reloaded = provider_template_views(&config).expect("views must reload");
    let view = reloaded
        .iter()
        .find(|view| view.template.id == "custom-policy")
        .expect("the upserted template must be present");

    let value = template_strategy_value(&view.template);
    assert_eq!(value["sync_strategy"], json!("opencode_go"));
    assert_eq!(value["quota_strategy"], json!("commandcode"));
    assert_eq!(value["error_strategy"], json!("generic"));
    assert_eq!(value["transport_strategy"], json!("opencode_zen_sidecar"));
    assert_eq!(views.len(), reloaded.len());
}

/// AC-001: the built-in catalog is exactly the four CommandCode plan templates,
/// OpenCode Go and OpenCode Zen Free; the legacy OpenCode Zen built-in is gone
/// and each built-in carries its approved strategies.
#[test]
fn builtin_catalog_ships_four_commandcode_plans_and_opencode_templates() {
    let builtins = builtin_templates().expect("the built-in snapshot must parse");
    let mut ids: Vec<String> = builtins.iter().map(|t| t.id.clone()).collect();
    ids.sort();
    assert_eq!(
        ids,
        vec![
            "commandcode-go".to_string(),
            "commandcode-goat".to_string(),
            "commandcode-max".to_string(),
            "commandcode-pro".to_string(),
            "opencode-go".to_string(),
            "opencode-zen-free".to_string(),
            "qianfan-token-plan-anthropic".to_string(),
            "qianfan-token-plan-openai".to_string(),
        ],
        "the catalog must ship exactly the four CommandCode plan templates, the two OpenCode templates and the two Qianfan TokenPlan templates"
    );
    assert!(
        !ids.iter().any(|id| id == "commandcode"),
        "the legacy commandcode built-in must be removed"
    );
    assert!(
        !ids.iter().any(|id| id == "opencode-zen"),
        "the OpenCode Zen built-in must be removed"
    );

    let values: Vec<Value> = builtins.iter().map(template_strategy_value).collect();
    let by_id = |id: &str| {
        values
            .iter()
            .find(|value| value["id"] == json!(id))
            .unwrap_or_else(|| panic!("the {id} built-in must exist"))
    };

    for id in [
        "commandcode-go",
        "commandcode-goat",
        "commandcode-pro",
        "commandcode-max",
    ] {
        let plan = by_id(id);
        assert_eq!(plan["sync_strategy"], json!("generic"), "{id} sync strategy");
        assert_eq!(plan["quota_strategy"], json!("commandcode"), "{id} quota strategy");
        assert_eq!(plan["error_strategy"], json!("generic"), "{id} error strategy");
    }

    let go = by_id("opencode-go");
    assert_eq!(go["sync_strategy"], json!("opencode_go"));
    assert_eq!(go["quota_strategy"], json!("opencode_go"));
    assert_eq!(go["error_strategy"], json!("generic"));
    assert_eq!(
        go["models_url"],
        json!("https://opencode.ai/zen/go/v1/models"),
        "the Go built-in must use the Go model-list URL"
    );
    assert_eq!(go["base_url"], json!("https://opencode.ai/zen/go/v1"));

    let zen_free = by_id("opencode-zen-free");
    assert_eq!(zen_free["transport_strategy"], json!("opencode_zen_sidecar"));
    assert_eq!(zen_free["sync_strategy"], json!("generic"));
    assert_eq!(zen_free["quota_strategy"], json!("none"));
    assert_eq!(zen_free["error_strategy"], json!("generic"));
    assert_eq!(zen_free["icon"], json!("opencode"));
}

/// AC-003: the Go baseline declares exactly the 20 Chat Completions and six
/// Responses models with explicit protocols on the Go URL; Messages-only models
/// are absent and the Zen URL is never used.
#[test]
fn opencode_go_baseline_declares_chat_and_responses_models_on_the_go_url() {
    let go = find_builtin_template("opencode-go").expect("the Go built-in must exist");

    assert_eq!(
        go.models_url.as_deref(),
        Some("https://opencode.ai/zen/go/v1/models"),
        "the Go model-list URL must be /zen/go/v1/models"
    );
    assert_eq!(go.source, "https://opencode.ai/zen/go/v1/models");
    assert_eq!(go.base_url, "https://opencode.ai/zen/go/v1");

    let chat = go
        .models
        .iter()
        .filter(|model| model.protocol == Some(UpstreamProtocol::ChatCompletions))
        .count();
    let responses = go
        .models
        .iter()
        .filter(|model| model.protocol == Some(UpstreamProtocol::Responses))
        .count();
    assert_eq!(
        chat, 20,
        "the Go baseline must declare the 20 Chat Completions models"
    );
    assert_eq!(
        responses, 6,
        "the Go baseline must declare the six Responses models"
    );
    assert_eq!(
        go.models.len(),
        chat + responses,
        "Messages-only models must be absent from the Go baseline"
    );
    assert!(
        go.models.iter().all(|model| model.protocol.is_some()),
        "every declared Go model must pin an explicit Chat/Responses protocol"
    );
    assert!(
        !go.models_url
            .as_deref()
            .unwrap_or_default()
            .contains("/zen/v1/models"),
        "the Go baseline must never reference the Zen model-list URL"
    );
}

/// AC-004: provider upsert binds a known template id, unbinds with `null`, and
/// rejects an unknown or deleted template id without writing.
#[test]
fn provider_upsert_binds_and_unbinds_through_template_id() {
    let _home = super::isolated_temp_home("provider-upsert-binding");

    let mut config = GatewayConfig::default();
    config.provider_templates.push(ProviderTemplateState {
        template_id: "custom-1".to_string(),
        template: Some(template_with_models(
            "custom-1",
            None,
            UpstreamProtocol::ChatCompletions,
            vec![],
        )),
        synced_at: None,
        source: None,
    });
    crate::ai_gateway::storage::write_config(&config).expect("seed the custom template");

    let mut bound = GatewayUpstreamProvider {
        id: "p-bind".to_string(),
        name: "P Bind".to_string(),
        base_url: "https://p.example.com/v1".to_string(),
        enabled: true,
        ..GatewayUpstreamProvider::default()
    };
    bound.template_id = Some("custom-1".to_string());
    let after_bind = crate::ai_gateway::commands::ai_gateway_upsert_provider(bound.clone(), None)
        .expect("binding to a known template must succeed");
    assert_eq!(
        after_bind
            .providers
            .iter()
            .find(|provider| provider.id == "p-bind")
            .and_then(|provider| provider.template_id.as_deref()),
        Some("custom-1"),
        "the provider must be bound to the submitted template"
    );

    let mut unbound = bound;
    unbound.template_id = None;
    let after_unbind = crate::ai_gateway::commands::ai_gateway_upsert_provider(unbound, None)
        .expect("unbinding must succeed");
    assert_eq!(
        after_unbind
            .providers
            .iter()
            .find(|provider| provider.id == "p-bind")
            .and_then(|provider| provider.template_id.clone()),
        None,
        "`template_id: null` must unbind the provider"
    );
}

/// AC-004 / AC-006: a submitted unknown or deleted template id is rejected
/// before anything is written.
#[test]
fn provider_upsert_rejects_unknown_or_deleted_template_without_writing() {
    let _home = super::isolated_temp_home("provider-upsert-reject");

    let mut config = GatewayConfig::default();
    config.deleted_template_ids.push("opencode-zen".to_string());
    crate::ai_gateway::storage::write_config(&config).expect("seed a deleted template id");
    let before = crate::ai_gateway::storage::read_config().expect("read seeded config");

    for rejected in ["does-not-exist", "opencode-zen"] {
        let mut provider = GatewayUpstreamProvider {
            id: format!("p-{rejected}"),
            name: "P".to_string(),
            base_url: "https://p.example.com/v1".to_string(),
            enabled: true,
            ..GatewayUpstreamProvider::default()
        };
        provider.template_id = Some(rejected.to_string());

        let result = crate::ai_gateway::commands::ai_gateway_upsert_provider(provider, None);
        assert!(
            result.is_err(),
            "binding to an unknown or deleted template id '{rejected}' must be rejected"
        );
        let after = crate::ai_gateway::storage::read_config().expect("read config after reject");
        assert_eq!(
            after.providers.len(),
            before.providers.len(),
            "a rejected binding must not write the configuration"
        );
    }
}

// ---------------------------------------------------------------------------
// Go synchronization (REQ-004): declaration-aware reconciliation.
// ---------------------------------------------------------------------------

/// Build a persisted Go template from declarations via the snapshot parser, so
/// the fixture carries `sync_strategy: opencode_go` on the wire and never relies
/// on a `ProviderTemplate` struct literal.
fn go_template_with_declarations(declarations: &[(&str, &str)]) -> ProviderTemplate {
    let models: Vec<Value> = declarations
        .iter()
        .map(|(id, protocol)| json!({"upstream_model": id, "protocol": protocol, "enabled": true}))
        .collect();
    let snapshot = json!([{
        "id": "opencode-go",
        "name": "OpenCode Go",
        "base_url": "https://opencode.ai/zen/go/v1",
        "protocol": "chat_completions",
        "source": "https://opencode.ai/zen/go/v1/models",
        "models_url": "https://opencode.ai/zen/go/v1/models",
        "sync_strategy": "opencode_go",
        "quota_strategy": "opencode_go",
        "error_strategy": "generic",
        "models": models,
    }]);
    parse_template_snapshot(&snapshot.to_string())
        .expect("the Go template fixture must parse")
        .remove(0)
}

/// A configuration seeded with one Go template and one provider bound to it.
fn go_bound_config(declarations: &[(&str, &str)]) -> GatewayConfig {
    let template = go_template_with_declarations(declarations);
    let mut config = GatewayConfig::default();
    config.provider_templates.push(ProviderTemplateState {
        template_id: "opencode-go".to_string(),
        template: Some(template),
        synced_at: Some(123),
        source: Some("https://opencode.ai/zen/go/v1/models".to_string()),
    });
    let provider = GatewayUpstreamProvider {
        id: "go-p".to_string(),
        name: "Go Provider".to_string(),
        base_url: "https://opencode.ai/zen/go/v1".to_string(),
        template_id: Some("opencode-go".to_string()),
        protocol: UpstreamProtocol::ChatCompletions,
        enabled: true,
        ..GatewayUpstreamProvider::default()
    };
    config.providers.push(provider);
    config
}

/// AC-007 / AC-008: a Go sync keeps only declared Chat/Responses ids with their
/// declared protocols; undeclared, Messages-only and metadata-less ids are never
/// added as mappings or guessed as Chat.
#[test]
fn go_sync_accepts_only_declared_chat_and_responses_ids() {
    let mut config = go_bound_config(&[
        ("go-chat-a", "chat_completions"),
        ("go-resp-b", "responses"),
    ]);
    let body = json!({"data": [
        {"id": "go-chat-a", "name": "Go Chat A"},
        {"id": "go-resp-b", "name": "Go Resp B"},
        {"id": "go-undeclared", "name": "Undeclared"},
        {"id": "claude-messages-only", "name": "Messages Only"},
        {"id": "go-no-metadata", "name": "No Metadata"}
    ]});

    let (view, _notices) =
        apply_template_sync_from_body(&mut config, "opencode-go", &body.to_string())
            .expect("the declared Go sync must succeed");

    let ids: Vec<&str> = view
        .template
        .models
        .iter()
        .map(|model| model.upstream_model.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["go-chat-a", "go-resp-b"],
        "only template-declared ids may enter the Go model set"
    );
    assert_eq!(
        view.template.models[0].protocol,
        Some(UpstreamProtocol::ChatCompletions)
    );
    assert_eq!(
        view.template.models[1].protocol,
        Some(UpstreamProtocol::Responses)
    );

    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "go-p")
        .expect("the bound provider must exist");
    let mapping_ids: Vec<&str> = provider
        .mappings
        .iter()
        .map(|mapping| mapping.upstream_model.as_str())
        .collect();
    assert_eq!(
        mapping_ids,
        vec!["go-chat-a", "go-resp-b"],
        "only declared ids may be derived as provider mappings"
    );
    assert!(
        !mapping_ids.contains(&"claude-messages-only"),
        "a Messages-only id must never become a mapping"
    );
    assert!(
        !mapping_ids.contains(&"go-undeclared"),
        "an undeclared id must never be guessed as Chat"
    );
    assert!(
        !mapping_ids.contains(&"go-no-metadata"),
        "an id without declared metadata must not inherit the Chat default"
    );

    // The derived mappings must resolve the declared protocol (not only the id):
    // the declared Chat model stays on the provider's Chat protocol while the
    // declared Responses model carries an explicit Responses protocol.
    let chat_mapping = provider
        .mappings
        .iter()
        .find(|mapping| mapping.upstream_model == "go-chat-a")
        .expect("the declared Chat mapping must be derived");
    assert_eq!(
        chat_mapping.effective_protocol(provider.protocol),
        UpstreamProtocol::ChatCompletions,
        "the declared Chat mapping must resolve to Chat Completions"
    );
    let responses_mapping = provider
        .mappings
        .iter()
        .find(|mapping| mapping.upstream_model == "go-resp-b")
        .expect("the declared Responses mapping must be derived");
    assert_eq!(
        responses_mapping.protocol,
        Some(UpstreamProtocol::Responses),
        "the declared Responses mapping must carry an explicit Responses protocol"
    );
    assert_eq!(
        responses_mapping.effective_protocol(provider.protocol),
        UpstreamProtocol::Responses,
        "the declared Responses mapping must resolve to Responses"
    );
}

/// AC-001 / AC-007 / AC-008: a Go source entry that explicitly declares only
/// the `/responses` or `/messages` endpoint is accepted with that explicit
/// protocol even though the template never declared it, while an undeclared
/// metadata-less id is excluded.
#[test]
fn go_sync_accepts_endpoint_declared_responses_and_messages() {
    let mut config = go_bound_config(&[("go-chat-a", "chat_completions")]);
    let body = json!({"data": [
        {"id": "go-chat-a", "name": "Go Chat A"},
        {"id": "endpoint-resp", "name": "Endpoint Responses", "supported_endpoints": ["/responses"]},
        {"id": "endpoint-messages", "name": "Endpoint Messages", "supported_endpoints": ["/messages"]},
        {"id": "no-metadata", "name": "No Metadata"}
    ]});

    let (view, _notices) =
        apply_template_sync_from_body(&mut config, "opencode-go", &body.to_string())
            .expect("the endpoint-declared Go sync must succeed");

    let ids: Vec<&str> = view
        .template
        .models
        .iter()
        .map(|model| model.upstream_model.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["go-chat-a", "endpoint-resp", "endpoint-messages"],
        "endpoint-declared Responses and Messages ids may enter the Go set while a metadata-less id is excluded"
    );
    let endpoint_resp = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "endpoint-resp")
        .expect("the endpoint-declared Responses id must be present");
    assert_eq!(
        endpoint_resp.protocol,
        Some(UpstreamProtocol::Responses),
        "an endpoint-declared Responses id must carry an explicit Responses protocol"
    );
    let endpoint_messages = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "endpoint-messages")
        .expect("the endpoint-declared Messages id must be present");
    assert_eq!(
        serde_json::to_value(endpoint_messages.protocol).expect("serialize the messages protocol"),
        json!("anthropic_messages"),
        "an endpoint-declared Messages id must carry the native protocol"
    );
    assert!(
        !ids.contains(&"no-metadata"),
        "an undeclared metadata-less id must never be guessed and admitted"
    );

    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "go-p")
        .expect("the bound provider must exist");
    let derived_resp = provider
        .mappings
        .iter()
        .find(|mapping| mapping.upstream_model == "endpoint-resp")
        .expect("the endpoint-declared Responses id must be derived as a mapping");
    assert_eq!(
        derived_resp.protocol,
        Some(UpstreamProtocol::Responses),
        "the derived endpoint-declared mapping must carry the Responses protocol"
    );
    assert_eq!(
        derived_resp.effective_protocol(provider.protocol),
        UpstreamProtocol::Responses,
        "the derived endpoint-declared mapping must resolve to Responses"
    );
    let derived_messages = provider
        .mappings
        .iter()
        .find(|mapping| mapping.upstream_model == "endpoint-messages")
        .expect("the endpoint-declared Messages id must be derived as a mapping");
    assert_eq!(
        serde_json::to_value(derived_messages.protocol).expect("serialize the derived protocol"),
        json!("anthropic_messages"),
        "the derived endpoint-declared mapping must carry the native protocol"
    );
    assert_eq!(
        serde_json::to_value(derived_messages.effective_protocol(provider.protocol))
            .expect("serialize the effective protocol"),
        json!("anthropic_messages"),
        "the derived endpoint-declared mapping must resolve to the native protocol"
    );
    assert!(
        provider
            .mappings
            .iter()
            .all(|mapping| mapping.upstream_model != "no-metadata"),
        "an undeclared metadata-less id must never be guessed and derived as a mapping"
    );
}

/// AC-011: a Go sync whose source carries no compatible declared model is fatal,
/// names the Go URL and reason, never names the Zen URL, and changes no bytes.
#[test]
fn go_sync_with_no_compatible_declared_model_is_atomic_and_names_the_go_url() {
    let mut config = go_bound_config(&[("go-chat-a", "chat_completions")]);
    let before = serde_json::to_value(&config).expect("snapshot the config");
    let body = json!({"data": [
        {"id": "go-undeclared"},
        {"id": "claude-messages-only"}
    ]});

    let error = apply_template_sync_from_body(&mut config, "opencode-go", &body.to_string())
        .expect_err("a Go sync with no compatible declared model must fail");
    assert!(
        error.contains("https://opencode.ai/zen/go/v1/models"),
        "the Go sync failure must name the Go model-list URL: {error}"
    );
    assert!(
        !error.contains("/zen/v1/models"),
        "the Go sync must never name the Zen model-list URL: {error}"
    );
    assert_eq!(
        serde_json::to_value(&config).expect("snapshot the config"),
        before,
        "a failed Go sync must leave the configuration unchanged"
    );
}

/// AC-011: invalid JSON is a fatal no-write Go sync that names the Go URL.
#[test]
fn go_sync_invalid_json_is_atomic_and_names_the_go_url() {
    let mut config = go_bound_config(&[("go-chat-a", "chat_completions")]);
    let before = serde_json::to_value(&config).expect("snapshot the config");

    let error = apply_template_sync_from_body(&mut config, "opencode-go", "{not json")
        .expect_err("invalid JSON must fail the Go sync");
    assert!(
        error.contains("https://opencode.ai/zen/go/v1/models"),
        "the invalid-JSON failure must name the Go model-list URL: {error}"
    );
    assert_eq!(
        serde_json::to_value(&config).expect("snapshot the config"),
        before,
        "an invalid-JSON Go sync must leave the configuration unchanged"
    );
}

/// AC-009: a declared Go model removed from the source applies the existing
/// retirement, ignored-model, price-row and default-model cleanup atomically.
#[test]
fn go_sync_retires_a_removed_declared_model_with_the_existing_cleanup_rules() {
    let mut config = go_bound_config(&[
        ("go-chat-a", "chat_completions"),
        ("go-resp-b", "responses"),
    ]);
    {
        let provider = config
            .providers
            .iter_mut()
            .find(|provider| provider.id == "go-p")
            .expect("the bound provider must exist");
        provider.default_model = Some("go-resp-b".to_string());
        provider.mappings = vec![model_mapping("go-chat-a"), model_mapping("go-resp-b")];
    }
    config.model_prices.push(price_row("go-p", "go-resp-b"));

    let keep = json!({"data": [{"id": "go-chat-a"}, {"id": "go-resp-b"}]});
    apply_template_sync_from_body(&mut config, "opencode-go", &keep.to_string())
        .expect("the first Go sync must keep both declared models");

    let drop = json!({"data": [{"id": "go-chat-a"}]});
    apply_template_sync_from_body(&mut config, "opencode-go", &drop.to_string())
        .expect("the second Go sync must retire the removed declared model");

    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "go-p")
        .expect("the bound provider must exist");
    assert!(
        !provider
            .mappings
            .iter()
            .any(|mapping| mapping.upstream_model == "go-resp-b"),
        "the removed declared model must be retired"
    );
    assert!(
        provider
            .ignored_models
            .iter()
            .any(|model| model == "go-resp-b"),
        "the retired model must be recorded once in ignored_models"
    );
    assert!(
        provider.default_model.is_none(),
        "a default model naming the removed model must be cleared"
    );
    assert!(
        !config.model_prices.iter().any(|row| {
            row.provider_id.as_deref() == Some("go-p") && row.upstream_model == "go-resp-b"
        }),
        "the removed model's provider-scoped price row must be deleted"
    );
}

/// AC-010: a non-Go template keeps today's protocol-inheritance fallback; a
/// source entry without metadata still inherits the template protocol.
#[test]
fn generic_template_sync_keeps_the_protocol_inheritance_fallback() {
    let mut config = seeded_config(UpstreamProtocol::Responses, vec![]);
    let body = json!({"data": [{"id": "m1", "name": "M1"}]});

    let view = apply_template_sync_with(&mut config, "t", |_| Ok(body.to_string()), |_| Ok(()))
        .expect("a generic sync must accept a metadata-less entry");
    assert_eq!(
        view.template.models[0].protocol, None,
        "a generic entry without metadata must keep inheriting the template protocol"
    );

    let provider = apply_create_provider_from_template(
        &mut config,
        "t",
        "Generic Provider",
        "",
        UpstreamProtocol::ChatCompletions,
        "sk-generic",
        |_| Ok(()),
    )
    .expect("creating from the generic template must succeed");
    assert_eq!(
        provider.mappings[0].effective_protocol(provider.protocol),
        UpstreamProtocol::Responses,
        "the generic entry must inherit the template's Responses protocol"
    );
}

// ---------------------------------------------------------------------------
// 20261016-provider-template-reasoning-sync — Step 1.
//
// The source adapter enriches the ordinary CommandCode model list with the
// explicit client-catalog capabilities, every template sync replaces the
// declared reasoning-effort sets, and inherited mappings follow the template
// set while independent overrides survive. These tests pin the public
// template-sync/create/restore boundary only.
// ---------------------------------------------------------------------------

/// REQ-002 / REQ-003 / AC-003 / AC-005 (RED): a generic source that declares
/// `reasoningEfforts: ["low", "high"]` replaces the previous template capability
/// set `["low"]` and propagates the new set to an inherited provider mapping
/// that matched the previous template set.
#[test]
fn reasoning_metadata_sync_replaces_source_capabilities_for_template_and_inherited_mapping() {
    let previous = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![ProviderTemplateModel {
            upstream_model: "m".to_string(),
            display_name: Some("M".to_string()),
            reasoning_efforts: vec!["low".to_string()],
            ..ProviderTemplateModel::default()
        }],
    );
    let mut config = GatewayConfig::default();
    seed_template(&mut config, previous);
    let mut provider = bound_provider("p", "t");
    let mut mapping = model_mapping("m");
    mapping.display_name = Some("M".to_string());
    mapping.reasoning_efforts = vec!["low".to_string()];
    provider.mappings = vec![mapping];
    config.providers.push(provider);

    let body = json!({
        "data": [{"id": "m", "name": "M", "reasoningEfforts": ["low", "high"]}]
    })
    .to_string();
    let view = apply_template_sync_with(&mut config, "t", |_t| Ok(body.clone()), |_n| Ok(()))
        .expect("the declared capability array must sync");

    let template_model = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "m")
        .expect("the model must remain");
    assert_eq!(
        template_model.reasoning_efforts,
        vec!["low".to_string(), "high".to_string()],
        "the source reasoningEfforts array must replace the previous template set"
    );

    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "p")
        .expect("the bound provider must remain");
    let mapping = find_mapping(provider, "m").expect("the inherited mapping must remain");
    assert_eq!(
        mapping.reasoning_efforts,
        vec!["low".to_string(), "high".to_string()],
        "an inherited mapping must follow the new template capability set"
    );
}

/// A template model fixture whose display name mirrors its id and whose
/// reasoning-effort set is exactly `efforts`.
fn model_with_efforts(upstream_model: &str, efforts: &[&str]) -> ProviderTemplateModel {
    ProviderTemplateModel {
        upstream_model: upstream_model.to_string(),
        display_name: Some(upstream_model.to_string()),
        reasoning_efforts: efforts.iter().map(|effort| effort.to_string()).collect(),
        ..ProviderTemplateModel::default()
    }
}

/// REQ-002 / AC-003: a source array is trimmed, blank-dropped and deduplicated in
/// source order; an explicit `null` and an explicit `[]` both clear the previous
/// set; an absent field preserves it; and the camel `reasoningEfforts` wins over
/// a coexisting snake `reasoning_efforts`.
#[test]
fn sync_source_capability_semantics_distinguish_array_null_empty_and_absence() {
    let previous = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![
            model_with_efforts("replaced", &["low"]),
            model_with_efforts("cleared-null", &["low"]),
            model_with_efforts("cleared-empty", &["low"]),
            model_with_efforts("absent", &["low"]),
            model_with_efforts("precedence", &["low"]),
        ],
    );
    let mut config = GatewayConfig::default();
    seed_template(&mut config, previous);

    let body = json!({"data": [
        {"id": "replaced", "reasoningEfforts": [" low ", "high", "low", "  "]},
        {"id": "cleared-null", "reasoningEfforts": null},
        {"id": "cleared-empty", "reasoningEfforts": []},
        {"id": "absent"},
        {"id": "precedence", "reasoningEfforts": ["camel"], "reasoning_efforts": ["snake"]}
    ]})
    .to_string();

    let view = apply_template_sync_with(&mut config, "t", |_| Ok(body.clone()), |_| Ok(()))
        .expect("the declared capability field variants must sync");
    let efforts = |id: &str| {
        view.template
            .models
            .iter()
            .find(|model| model.upstream_model == id)
            .unwrap_or_else(|| panic!("the model {id} must remain"))
            .reasoning_efforts
            .clone()
    };

    assert_eq!(
        efforts("replaced"),
        vec!["low".to_string(), "high".to_string()],
        "an array is trimmed, blank-dropped and deduplicated in source order"
    );
    assert!(
        efforts("cleared-null").is_empty(),
        "an explicit null clears the previous set"
    );
    assert!(
        efforts("cleared-empty").is_empty(),
        "an explicit empty array clears the previous set"
    );
    assert_eq!(
        efforts("absent"),
        vec!["low".to_string()],
        "an absent field preserves the previous value"
    );
    assert_eq!(
        efforts("precedence"),
        vec!["camel".to_string()],
        "the camel reasoningEfforts wins over a coexisting snake field"
    );
}

/// REQ-002 / AC-004: a generic (non-CommandCode) source keeps its explicitly
/// declared tokens verbatim, including a token the CommandCode allowlist would
/// drop.
#[test]
fn sync_generic_source_capabilities_preserve_non_commandcode_tokens() {
    let previous = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![model_with_efforts("m", &["low"])],
    );
    let mut config = GatewayConfig::default();
    seed_template(&mut config, previous);

    let body = json!({"data": [
        {"id": "m", "name": "m", "reasoningEfforts": ["minimal", "off", "custom"]}
    ]})
    .to_string();
    let view = apply_template_sync_with(&mut config, "t", |_| Ok(body.clone()), |_| Ok(()))
        .expect("a generic source must sync its explicit tokens");
    assert_eq!(
        view.template.models[0].reasoning_efforts,
        vec!["minimal".to_string(), "off".to_string(), "custom".to_string()],
        "a generic source keeps its explicit non-CommandCode tokens"
    );
}

/// REQ-002 / AC-003 / AC-007: a declared capability value that is not a string
/// array — a boolean, an object, a string scalar, an array holding a non-string
/// or a nested array — is malformed: the sync fails naming the URL and never
/// publishes.
#[test]
fn sync_malformed_declared_capability_fails_without_publishing() {
    for bad in [
        json!(true),
        json!({"effort": "high"}),
        json!("high"),
        json!(["high", 3]),
        json!([["high"]]),
    ] {
        let mut config = seeded_config(
            UpstreamProtocol::ChatCompletions,
            vec![model_with_efforts("m", &["low"])],
        );
        let before = serde_json::to_value(&config).expect("encode before");
        let body = json!({"data": [{"id": "m", "name": "m", "reasoningEfforts": bad}]}).to_string();

        let error = apply_template_sync_with(
            &mut config,
            "t",
            |_| Ok(body.clone()),
            |_next: &GatewayConfig| -> Result<(), String> {
                panic!("a malformed capability must not persist")
            },
        )
        .expect_err("a malformed declared capability must fail the sync");

        assert!(
            error.contains(SYNC_URL),
            "the parse failure must name the URL: {error}"
        );
        assert_eq!(
            before,
            serde_json::to_value(&config).expect("encode after"),
            "a malformed capability must write nothing"
        );
    }
}

/// REQ-003 / AC-005: every mapping whose normalized set equals the previous
/// template set follows the new set — including a reordered-equivalent set and
/// every alias of the same upstream model on one provider — while a mapping with
/// an independently customized set is preserved.
#[test]
fn sync_updates_every_inherited_alias_and_preserves_independent_overrides() {
    let previous = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![model_with_efforts("m", &["low", "high"])],
    );
    let mut config = GatewayConfig::default();
    seed_template(&mut config, previous);

    let mut p1 = bound_provider("p1", "t");
    let mut inherited = model_mapping("m");
    inherited.reasoning_efforts = vec!["low".to_string(), "high".to_string()];
    let mut alias = model_mapping("m");
    alias.local_model = "m-alias".to_string();
    alias.reasoning_efforts = vec!["high".to_string(), "low".to_string()];
    let mut customized = model_mapping("m");
    customized.local_model = "m-custom".to_string();
    customized.reasoning_efforts = vec!["low".to_string()];
    p1.mappings = vec![inherited, alias, customized];
    config.providers.push(p1);

    let mut p2 = bound_provider("p2", "t");
    let mut inherited_p2 = model_mapping("m");
    inherited_p2.reasoning_efforts = vec!["low".to_string(), "high".to_string()];
    p2.mappings = vec![inherited_p2];
    config.providers.push(p2);

    let body = json!({"data": [{"id": "m", "name": "m", "reasoningEfforts": ["medium", "high"]}]})
        .to_string();
    apply_template_sync_with(&mut config, "t", |_| Ok(body.clone()), |_| Ok(()))
        .expect("the capability change must propagate");

    let p1 = config
        .providers
        .iter()
        .find(|provider| provider.id == "p1")
        .expect("p1 must remain");
    let by_local = |local: &str| {
        p1.mappings
            .iter()
            .find(|mapping| mapping.local_model == local)
            .unwrap_or_else(|| panic!("the mapping {local} must remain"))
    };
    assert_eq!(
        by_local("m").reasoning_efforts,
        vec!["medium".to_string(), "high".to_string()],
        "an exact inherited set follows the new template set"
    );
    assert_eq!(
        by_local("m-alias").reasoning_efforts,
        vec!["medium".to_string(), "high".to_string()],
        "a reordered-equivalent set counts as inherited and follows the new set"
    );
    assert_eq!(
        by_local("m-custom").reasoning_efforts,
        vec!["low".to_string()],
        "an independently customized set must survive"
    );

    let p2 = config
        .providers
        .iter()
        .find(|provider| provider.id == "p2")
        .expect("p2 must remain");
    assert_eq!(
        find_mapping(p2, "m")
            .expect("p2's mapping")
            .reasoning_efforts,
        vec!["medium".to_string(), "high".to_string()],
        "every bound provider's inherited mapping follows the new set"
    );
}

/// REQ-003 / AC-006: capability maintenance never changes provider, mapping or
/// template enablement/health, never resurrects an ignored model, updates the
/// existing metadata of a disabled template model without creating a mapping,
/// and gives a newly created mapping the current template capabilities.
#[test]
fn sync_updates_metadata_without_resurrecting_or_enabling() {
    let previous = template_with_models(
        "t",
        Some(SYNC_URL),
        UpstreamProtocol::ChatCompletions,
        vec![
            model_with_efforts("kept", &["low"]),
            model_with_efforts("ud-model", &["low"]),
            ProviderTemplateModel {
                upstream_model: "disabled-template".to_string(),
                display_name: Some("Disabled Template".to_string()),
                enabled: false,
                reasoning_efforts: vec!["low".to_string()],
                ..ProviderTemplateModel::default()
            },
            ProviderTemplateModel {
                upstream_model: "disabled-absent".to_string(),
                display_name: Some("Disabled Absent".to_string()),
                enabled: false,
                reasoning_efforts: vec!["low".to_string()],
                ..ProviderTemplateModel::default()
            },
            model_with_efforts("ignored", &["low"]),
        ],
    );
    let mut config = GatewayConfig::default();
    seed_template(&mut config, previous);

    let mut provider = bound_provider("p", "t");
    provider.enabled = false;
    let mut kept = model_mapping("kept");
    kept.reasoning_efforts = vec!["low".to_string()];
    let mut user_disabled = model_mapping("ud-model");
    user_disabled.enabled = false;
    user_disabled.reasoning_efforts = vec!["low".to_string()];
    let mut disabled_template_mapping = model_mapping("disabled-template");
    disabled_template_mapping.reasoning_efforts = vec!["low".to_string()];
    provider.mappings = vec![kept, user_disabled, disabled_template_mapping];
    provider.ignored_models = vec!["ignored".to_string()];
    config.providers.push(provider);

    let body = json!({"data": [
        {"id": "kept", "reasoningEfforts": ["low", "high"]},
        {"id": "ud-model", "reasoningEfforts": ["low", "high"]},
        {"id": "disabled-template", "reasoningEfforts": ["low", "high"]},
        {"id": "disabled-absent", "reasoningEfforts": ["low", "high"]},
        {"id": "ignored", "reasoningEfforts": ["low", "high"]},
        {"id": "new-model", "reasoningEfforts": ["low", "high"]}
    ]})
    .to_string();
    apply_template_sync_with(&mut config, "t", |_| Ok(body.clone()), |_| Ok(()))
        .expect("the metadata maintenance must succeed");

    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "p")
        .expect("the bound provider must remain");
    assert!(!provider.enabled, "a disabled provider must stay disabled");

    let kept = find_mapping(provider, "kept").expect("the enabled mapping must remain");
    assert!(kept.enabled, "an enabled mapping stays enabled");
    assert_eq!(
        kept.reasoning_efforts,
        vec!["low".to_string(), "high".to_string()],
        "an enabled mapping follows the new set"
    );

    let user_disabled = find_mapping(provider, "ud-model").expect("the user-disabled mapping");
    assert!(
        !user_disabled.enabled,
        "a user-disabled mapping must stay disabled"
    );
    assert_eq!(
        user_disabled.reasoning_efforts,
        vec!["low".to_string(), "high".to_string()],
        "a user-disabled mapping still receives metadata maintenance"
    );

    let disabled_template_mapping = find_mapping(provider, "disabled-template")
        .expect("the existing mapping of a disabled template model must remain");
    assert_eq!(
        disabled_template_mapping.reasoning_efforts,
        vec!["low".to_string(), "high".to_string()],
        "an existing inherited mapping of a disabled template model follows the new set"
    );

    assert!(
        find_mapping(provider, "disabled-absent").is_none(),
        "a disabled template model must not create a new mapping"
    );
    assert!(
        find_mapping(provider, "ignored").is_none(),
        "an ignored model must never be resurrected"
    );
    let new_model = find_mapping(provider, "new-model").expect("a new enabled model must be added");
    assert_eq!(
        new_model.reasoning_efforts,
        vec!["low".to_string(), "high".to_string()],
        "a newly created mapping copies the current template capabilities"
    );
}

/// REQ-004 / AC-007: when persistence fails, the staged capability changes are
/// never published to the template or to any inherited mapping.
#[test]
fn sync_persist_failure_leaves_declared_capabilities_unpublished() {
    let mut config = seeded_config(
        UpstreamProtocol::ChatCompletions,
        vec![model_with_efforts("m", &["low"])],
    );
    let mut provider = bound_provider("p", "t");
    let mut mapping = model_mapping("m");
    mapping.reasoning_efforts = vec!["low".to_string()];
    provider.mappings = vec![mapping];
    config.providers.push(provider);
    let before = serde_json::to_value(&config).expect("encode before");

    let body = json!({"data": [{"id": "m", "reasoningEfforts": ["medium"]}]}).to_string();
    let error = apply_template_sync_with(
        &mut config,
        "t",
        |_| Ok(body.clone()),
        |_next: &GatewayConfig| -> Result<(), String> { Err("disk full".to_string()) },
    )
    .expect_err("a failed persist must fail the sync");

    assert!(error.contains("disk full"), "the reason must surface: {error}");
    assert_eq!(
        before,
        serde_json::to_value(&config).expect("encode after"),
        "a failed persistence must leave every declared capability unpublished"
    );
}

/// REQ-003 / REQ-006: a previously ignored model can be restored from the
/// current template data and the restored mapping copies the template's current
/// capabilities.
#[test]
fn restore_provider_model_copies_current_template_capabilities() {
    let mut config = seeded_config(
        UpstreamProtocol::ChatCompletions,
        vec![model_with_efforts("m", &["low", "high"])],
    );
    let mut provider = bound_provider("p", "t");
    provider.ignored_models = vec!["m".to_string()];
    provider.mappings = Vec::new();
    config.providers.push(provider);

    apply_restore_provider_model(&mut config, "p", "m", |_| Ok(()))
        .expect("an ignored model present in the template must restore");

    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "p")
        .expect("the bound provider must remain");
    let restored = find_mapping(provider, "m").expect("the restored mapping must exist");
    assert_eq!(
        restored.reasoning_efforts,
        vec!["low".to_string(), "high".to_string()],
        "a restored mapping copies the current template capabilities"
    );
    assert!(
        !provider.ignored_models.iter().any(|model| model == "m"),
        "the restored model must leave the ignored set"
    );
}

/// REQ-005 / AC-009: the existing terminal projection boundary reflects a
/// template-sync capability addition as new OpenCode variants and a later
/// explicit clear as their removal.
#[test]
fn template_sync_capabilities_add_and_remove_opencode_variants_through_projection() {
    let mut config = seeded_config(
        UpstreamProtocol::ChatCompletions,
        vec![model_with_efforts("m", &[])],
    );
    let mut provider = bound_provider("p", "t");
    provider.mappings = vec![model_mapping("m")];
    config.providers.push(provider);

    let add = json!({"data": [{"id": "m", "name": "m", "reasoningEfforts": ["low", "high"]}]})
        .to_string();
    apply_template_sync_with(&mut config, "t", |_| Ok(add.clone()), |_| Ok(()))
        .expect("the capability addition must sync");
    assert_eq!(
        find_mapping(&config.providers[0], "m")
            .expect("the mapping must remain")
            .reasoning_efforts,
        vec!["low".to_string(), "high".to_string()],
        "the sync must save the added capabilities on the mapping"
    );

    let generated = build_gateway_provider(
        "g",
        "opencode",
        "http://127.0.0.1:17688",
        "local-key",
        &config.providers,
        TerminalSyncProfile::RELEASE,
    )
    .expect("the opencode projection must build");
    assert_eq!(
        generated["tool_config"]["models"]["m"]["reasoning"],
        json!(true),
        "added capabilities must project the reasoning flag: {generated}"
    );
    assert_eq!(
        generated["tool_config"]["models"]["m"]["variants"],
        json!({
            "low": {"reasoningEffort": "low"},
            "high": {"reasoningEffort": "high"},
        }),
        "added capabilities must project as opencode variants: {generated}"
    );

    let clear = json!({"data": [{"id": "m", "name": "m", "reasoningEfforts": []}]}).to_string();
    apply_template_sync_with(&mut config, "t", |_| Ok(clear.clone()), |_| Ok(()))
        .expect("the capability clear must sync");
    assert!(
        find_mapping(&config.providers[0], "m")
            .expect("the mapping must remain")
            .reasoning_efforts
            .is_empty(),
        "the sync must clear the mapping capabilities"
    );

    let generated = build_gateway_provider(
        "g",
        "opencode",
        "http://127.0.0.1:17688",
        "local-key",
        &config.providers,
        TerminalSyncProfile::RELEASE,
    )
    .expect("the opencode projection must build");
    assert!(
        generated["tool_config"]["models"]["m"].get("variants").is_none(),
        "cleared capabilities must remove the opencode variants: {generated}"
    );
    assert!(
        generated["tool_config"]["models"]["m"].get("reasoning").is_none(),
        "cleared capabilities must remove the reasoning flag: {generated}"
    );
}

// ---------------------------------------------------------------------------
// 20261016-provider-template-reasoning-sync — Step 1, source adapter.
//
// These tests drive the deterministic fetch seam the frozen plan permits inside
// `templates.rs`:
//
//     pub(in crate::ai_gateway) async fn fetch_template_models_with<F, Fut>(
//         template: &ProviderTemplate,
//         fetch: F,
//     ) -> Result<String, String>
//     where
//         F: FnMut(String) -> Fut + Send,
//         Fut: std::future::Future<Output = Result<String, String>> + Send;
//
// It returns one enriched ordinary-list JSON body; the production
// `fetch_template_models` calls it with a credential-free GET through the
// existing 15-second client. These tests therefore await the backend adding the
// exact seam and are not compile-green before it exists.
// ---------------------------------------------------------------------------

const COMMANDCODE_ORDINARY_URL: &str = "https://api.commandcode.ai/provider/v1/models";
const COMMANDCODE_CLIENT_URL: &str = "https://api.commandcode.ai/provider/v1/models?view=client";

/// A canonical CommandCode template fixture whose `models_url` is the official
/// ordinary list.
fn commandcode_template(models: Vec<ProviderTemplateModel>) -> ProviderTemplate {
    ProviderTemplate {
        id: "commandcode-max".to_string(),
        name: "CommandCode Max".to_string(),
        description: String::new(),
        base_url: "https://api.commandcode.ai/provider/v1".to_string(),
        protocol: UpstreamProtocol::ChatCompletions,
        source: COMMANDCODE_ORDINARY_URL.to_string(),
        models_url: Some(COMMANDCODE_ORDINARY_URL.to_string()),
        models,
        icon: None,
        ..ProviderTemplate::default()
    }
}

/// REQ-001 / AC-001: the canonical CommandCode adapter requests the ordinary
/// list and then the client catalog, keeps only ordinary-list membership while
/// retaining its names and endpoint protocols, and joins capabilities by exact
/// upstream id without credentials.
#[tokio::test]
async fn fetch_commandcode_source_joins_client_capabilities_by_exact_id() {
    let template = commandcode_template(vec![
        ProviderTemplateModel {
            upstream_model: "chat-a".to_string(),
            display_name: Some("Chat A".to_string()),
            protocol: Some(UpstreamProtocol::ChatCompletions),
            ..ProviderTemplateModel::default()
        },
        ProviderTemplateModel {
            upstream_model: "messages-b".to_string(),
            display_name: Some("Messages B".to_string()),
            protocol: Some(UpstreamProtocol::AnthropicMessages),
            ..ProviderTemplateModel::default()
        },
    ]);
    let ordinary = json!({"data": [
        {"id": "chat-a", "name": "Chat A", "supported_endpoints": ["/chat/completions"]},
        {"id": "messages-b", "name": "Messages B", "supported_endpoints": ["/messages"]}
    ]})
    .to_string();
    let client = json!({
        "schemaVersion": 1,
        "data": [
            {"id": "chat-a", "reasoningEfforts": ["low", "high"]},
            {"id": "messages-b", "reasoningEfforts": ["medium"]},
            {"id": "hidden-extra", "reasoningEfforts": ["max"]}
        ]
    })
    .to_string();

    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_in = seen.clone();
    let body = fetch_template_models_with(&template, move |requested: String| {
        seen_in.lock().expect("url log").push(requested.clone());
        let reply = if requested.contains("view=client") {
            client.clone()
        } else {
            ordinary.clone()
        };
        async move { Ok::<String, String>(reply) }
    })
    .await
    .expect("the CommandCode adapter must join both official sources");

    assert_eq!(
        *seen.lock().expect("url log"),
        vec![
            COMMANDCODE_ORDINARY_URL.to_string(),
            COMMANDCODE_CLIENT_URL.to_string()
        ],
        "the adapter must request the ordinary list and then the client catalog"
    );

    let mut config = GatewayConfig::default();
    seed_template(&mut config, template);
    let (view, _) = apply_template_sync_from_body(&mut config, "commandcode-max", &body)
        .expect("the enriched ordinary body must sync");

    let ids: Vec<&str> = view
        .template
        .models
        .iter()
        .map(|model| model.upstream_model.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["chat-a", "messages-b"],
        "only ordinary-list models may remain"
    );

    let chat = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "chat-a")
        .expect("chat-a must remain");
    assert_eq!(
        chat.reasoning_efforts,
        vec!["low".to_string(), "high".to_string()],
        "the client capability array must be joined by exact id"
    );
    assert_eq!(
        chat.protocol,
        Some(UpstreamProtocol::ChatCompletions),
        "the ordinary endpoint protocol must be retained"
    );

    let messages = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "messages-b")
        .expect("messages-b must remain");
    assert_eq!(
        messages.reasoning_efforts,
        vec!["medium".to_string()],
        "the client capability array must be joined by exact id"
    );
    assert_eq!(
        messages.protocol,
        Some(UpstreamProtocol::AnthropicMessages),
        "the ordinary Messages endpoint declaration must be retained"
    );
    assert!(
        view.template
            .models
            .iter()
            .all(|model| model.upstream_model != "hidden-extra"),
        "a client-only entry must never add a model"
    );
}

/// REQ-001 / AC-002: a non-canonical custom URL fetches only that configured
/// source — with no extra official lookup — and its explicit inline capability
/// fields are consumed. A CommandCode template with a different URL is covered
/// by the same non-canonical branch.
#[tokio::test]
async fn fetch_generic_source_requests_only_the_configured_url() {
    let configured_url = "https://custom.example.com/v1/models".to_string();
    let template = template_with_models(
        "custom",
        Some(&configured_url),
        UpstreamProtocol::ChatCompletions,
        vec![],
    );

    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_in = seen.clone();
    let expected = configured_url.clone();
    let body = fetch_template_models_with(&template, move |requested: String| {
        seen_in.lock().expect("url log").push(requested.clone());
        let reply = if requested == expected {
            json!({"data": [{"id": "m", "name": "M", "reasoningEfforts": ["minimal", "custom"]}]})
                .to_string()
        } else {
            String::new()
        };
        async move { Ok::<String, String>(reply) }
    })
    .await
    .expect("a custom source must fetch once");

    assert_eq!(
        *seen.lock().expect("url log"),
        vec![configured_url.clone()],
        "a non-canonical URL must fetch only the configured source"
    );

    let mut config = GatewayConfig::default();
    seed_template(&mut config, template);
    let (view, _) = apply_template_sync_from_body(&mut config, "custom", &body)
        .expect("the inline capability fields must sync");
    assert_eq!(
        view.template.models[0].reasoning_efforts,
        vec!["minimal".to_string(), "custom".to_string()],
        "a generic source keeps its explicit inline tokens"
    );
}

/// REQ-001 / REQ-002 / REQ-004 / AC-003 / AC-007: a CommandCode client id absent
/// from the client catalog preserves the previous template value instead of
/// clearing it.
#[tokio::test]
async fn fetch_commandcode_missing_client_id_preserves_previous_capabilities() {
    let template = commandcode_template(vec![ProviderTemplateModel {
        upstream_model: "kept".to_string(),
        display_name: Some("Kept".to_string()),
        protocol: Some(UpstreamProtocol::ChatCompletions),
        reasoning_efforts: vec!["low".to_string()],
        ..ProviderTemplateModel::default()
    }]);
    let ordinary = json!({"data": [
        {"id": "kept", "name": "Kept", "supported_endpoints": ["/chat/completions"]}
    ]})
    .to_string();
    let client = json!({
        "schemaVersion": 1,
        "data": [{"id": "other", "reasoningEfforts": ["max"]}]
    })
    .to_string();

    let body = fetch_template_models_with(&template, move |requested: String| {
        let reply = if requested.contains("view=client") {
            client.clone()
        } else {
            ordinary.clone()
        };
        async move { Ok::<String, String>(reply) }
    })
    .await
    .expect("the join must succeed when a client id is absent");

    let mut config = GatewayConfig::default();
    seed_template(&mut config, template);
    let (view, _) = apply_template_sync_from_body(&mut config, "commandcode-max", &body)
        .expect("the sync must succeed");
    let kept = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "kept")
        .expect("kept must remain");
    assert_eq!(
        kept.reasoning_efforts,
        vec!["low".to_string()],
        "a missing supplemental id must preserve the previous value"
    );
}

/// REQ-004 / AC-004 / AC-007: a client request failure, an unsupported client
/// schema and a malformed declared capability are each fatal, name the client
/// URL and publish no body.
#[tokio::test]
async fn fetch_commandcode_client_failures_are_fatal_without_a_body() {
    let template = commandcode_template(vec![]);
    let ordinary_body = || json!({"data": [{"id": "a", "name": "A"}]}).to_string();

    let transport = fetch_template_models_with(&template, {
        let ordinary = ordinary_body();
        move |requested: String| {
            let reply: Result<String, String> = if requested.contains("view=client") {
                Err("connection refused".to_string())
            } else {
                Ok(ordinary.clone())
            };
            async move { reply }
        }
    })
    .await;
    let error = transport.expect_err("a client transport failure must be fatal");
    assert!(
        error.contains("view=client"),
        "the client failure must name the client URL: {error}"
    );

    let unsupported = fetch_template_models_with(&template, {
        let ordinary = ordinary_body();
        move |requested: String| {
            let reply: Result<String, String> = if requested.contains("view=client") {
                Ok(json!({"schemaVersion": 2, "data": [{"id": "a", "reasoningEfforts": ["low"]}]})
                    .to_string())
            } else {
                Ok(ordinary.clone())
            };
            async move { reply }
        }
    })
    .await;
    let error = unsupported.expect_err("an unsupported client schema must be fatal");
    assert!(
        error.contains("view=client"),
        "the schema failure must name the client URL: {error}"
    );

    let malformed = fetch_template_models_with(&template, {
        let ordinary = ordinary_body();
        move |requested: String| {
            let reply: Result<String, String> = if requested.contains("view=client") {
                Ok(json!({"schemaVersion": 1, "data": [{"id": "a", "reasoningEfforts": true}]})
                    .to_string())
            } else {
                Ok(ordinary.clone())
            };
            async move { reply }
        }
    })
    .await;
    let error = malformed.expect_err("a malformed declared capability must be fatal");
    assert!(
        error.contains("view=client"),
        "the malformed capability must name the client URL: {error}"
    );
}

/// REQ-002 / AC-004: CommandCode client metadata containing `off`, duplicates,
/// blanks and supported values yields only the Provider API five-value set once
/// in source order; `off` is never exported.
#[tokio::test]
async fn fetch_commandcode_source_filters_efforts_to_the_provider_api_set() {
    let template = commandcode_template(vec![]);
    let ordinary = json!({"data": [
        {"id": "cc-model", "name": "CC Model", "supported_endpoints": ["/chat/completions"]}
    ]})
    .to_string();
    let client = json!({
        "schemaVersion": 1,
        "data": [{
            "id": "cc-model",
            "reasoningEfforts": ["off", " low ", "medium", "low", "high", "xhigh", "max", "bogus", ""]
        }]
    })
    .to_string();

    let body = fetch_template_models_with(&template, move |requested: String| {
        let reply = if requested.contains("view=client") {
            client.clone()
        } else {
            ordinary.clone()
        };
        async move { Ok::<String, String>(reply) }
    })
    .await
    .expect("the CommandCode adapter must succeed");

    let mut config = GatewayConfig::default();
    seed_template(&mut config, template);
    let (view, _) = apply_template_sync_from_body(&mut config, "commandcode-max", &body)
        .expect("the enriched body must sync");
    let model = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "cc-model")
        .expect("cc-model must remain");
    assert_eq!(
        model.reasoning_efforts,
        vec![
            "low".to_string(),
            "medium".to_string(),
            "high".to_string(),
            "xhigh".to_string(),
            "max".to_string(),
        ],
        "only the Provider API five-value set remains once in source order: {:?}",
        model.reasoning_efforts
    );
}

// ---------------------------------------------------------------------------
// Declared total context metadata (REQ-002, AC-003)
// ---------------------------------------------------------------------------

/// The declared total context window of a template model, read from its
/// persisted JSON shape. `None` means the model declares no value.
fn template_model_context(model: &ProviderTemplateModel) -> Option<u64> {
    serde_json::to_value(model)
        .ok()
        .and_then(|value| value.get("context_window").cloned())
        .and_then(|value| value.as_u64())
}

/// REQ-002 / AC-003: the captured CommandCode catalog keeps its declared
/// total context windows through the production model-list parser, without any
/// live request.
#[test]
fn live_catalog_fixture_retains_the_captured_context_values() {
    let models = sync_models(
        serde_json::from_str(LIVE_MODEL_CATALOG_2026_09_20).expect("the fixture must parse"),
    );

    for (upstream_model, expected) in [
        ("claude-sonnet-5", 1_000_000u64),
        ("claude-haiku-4-5-20251001", 200_000),
        ("gpt-5.6-sol", 1_050_000),
    ] {
        let model = models
            .iter()
            .find(|model| model.upstream_model == upstream_model)
            .unwrap_or_else(|| panic!("the captured catalog must carry {upstream_model}"));
        assert_eq!(
            template_model_context(model),
            Some(expected),
            "the captured catalog value of {upstream_model} must survive the model-list parser"
        );
    }
}

/// REQ-002 / AC-003: the CommandCode client-capability join keeps the ordinary
/// list's declared total context metadata and introduces no second request.
#[tokio::test]
async fn the_commandcode_join_preserves_the_ordinary_context_metadata() {
    let template = commandcode_template(vec![]);
    let ordinary = json!({"data": [
        {
            "id": "chat-a",
            "name": "Chat A",
            "context_length": 256000,
            "supported_endpoints": ["/chat/completions"]
        }
    ]})
    .to_string();
    let client = json!({
        "schemaVersion": 1,
        "data": [{"id": "chat-a", "reasoningEfforts": ["low", "high"]}]
    })
    .to_string();

    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_in = seen.clone();
    let body = fetch_template_models_with(&template, move |requested: String| {
        seen_in.lock().expect("url log").push(requested.clone());
        let reply = if requested.contains("view=client") {
            client.clone()
        } else {
            ordinary.clone()
        };
        async move { Ok::<String, String>(reply) }
    })
    .await
    .expect("the CommandCode adapter must join both official sources");

    assert_eq!(
        *seen.lock().expect("url log"),
        vec![
            COMMANDCODE_ORDINARY_URL.to_string(),
            COMMANDCODE_CLIENT_URL.to_string()
        ],
        "the capability join must introduce no extra request"
    );

    let mut config = GatewayConfig::default();
    seed_template(&mut config, template);
    let (view, _) = apply_template_sync_from_body(&mut config, "commandcode-max", &body)
        .expect("the enriched ordinary body must sync");
    let model = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "chat-a")
        .expect("chat-a must remain");
    assert_eq!(
        template_model_context(model),
        Some(256000),
        "the ordinary list's declared context window must survive the capability join"
    );
}

#[test]
fn zen_free_model_list_builtin_declares_models_url() {
    let templates = builtin_templates().expect("built-in templates must parse");
    let zen_free = templates
        .iter()
        .find(|template| template.id == "opencode-zen-free")
        .expect("the opencode-zen-free template must exist");
    assert_eq!(
        zen_free.models_url.as_deref(),
        Some("https://opencode.ai/zen/v1/models")
    );
}

#[test]
fn zen_free_model_list_sync_keeps_only_free_models() {
    use crate::ai_gateway::types_config::TransportStrategy;

    let previous_models = vec![
        ("big-pickle", "zen-free-big-pickle"),
        ("beam-free", "zen-free-beam"),
        ("mimo-v2.6-flash-free", "zen-free-mimo"),
        ("nemotron-3.5-super-vl-free", "zen-free-nemotron-vl"),
        ("nemotron-3.5-lightning-free", "zen-free-nemotron-lightning"),
        ("deepseek-v4.1-flash-free", "zen-free-deepseek"),
        ("glm-5.3-flash-free", "zen-free-glm"),
        ("flint-40b-free", "zen-free-flint-40b"),
    ];

    let mut template = crate::ai_gateway::types_config::ProviderTemplate {
        id: "opencode-zen-free".to_string(),
        name: "OpenCode Zen Free".to_string(),
        description: String::new(),
        base_url: "https://opencode.ai/zen/v1".to_string(),
        protocol: crate::ai_gateway::types_config::UpstreamProtocol::ChatCompletions,
        source: "https://opencode.ai/zen/v1/models".to_string(),
        models_url: Some("https://opencode.ai/zen/v1/models".to_string()),
        transport_strategy: TransportStrategy::OpencodeZenSidecar,
        models: previous_models
            .iter()
            .map(|(upstream, local)| {
                let mut m = template_model(upstream, Some("Name"), None, true);
                m.local_model = Some(local.to_string());
                m.reasoning_efforts = vec!["low".to_string()];
                m.context_window = Some(128000);
                m
            })
            .collect(),
        icon: Some("opencode".to_string()),
        ..crate::ai_gateway::types_config::ProviderTemplate::default()
    };

    let mut config = crate::ai_gateway::types_config::GatewayConfig::default();
    config.provider_templates.push(crate::ai_gateway::types_config::ProviderTemplateState {
        template_id: template.id.clone(),
        template: Some(template),
        synced_at: Some(1),
        source: Some("https://opencode.ai/zen/v1/models".to_string()),
    });

    let mut provider = bound_provider("p", "opencode-zen-free");
    provider.mappings = vec![model_mapping("zen-free-beam")];
    config.providers.push(provider);

    let body = serde_json::json!({
        "data": [
            {"id": "beam-free", "name": "Beam Free", "cost": {"text": {"input": {"price": 0.0, "cache": {"read": 0.0, "write": 0.0}}, "output": {"price": 0.0}}}},
            {"id": "glm-5.3-flash-free", "name": "GLM Free", "cost": {"text": {"input": {"price": 0.0, "cache": {"read": 0.0}}, "output": {"price": 0.0}}}},
            {"id": "new-model-free", "name": "New Model Free", "cost": {"text": {"input": {"price": 0.0, "cache": {"read": 0.0, "write": 0.0}}, "output": {"price": 0.0}}}},
            {"id": "glm-5.3", "name": "GLM Paid", "cost": {"text": {"input": {"price": 1.0, "cache": {"read": 0.0, "write": 0.0}}, "output": {"price": 2.0}}}}
        ]
    })
    .to_string();

    let view = apply_template_sync_with(&mut config, "opencode-zen-free", |_t| Ok(body.clone()), |_n| Ok(()))
        .expect("the payload must parse");

    let upstreams: Vec<&str> = view
        .template
        .models
        .iter()
        .map(|m| m.upstream_model.as_str())
        .collect();
    assert_eq!(upstreams.len(), 3, "only free models remain");
    assert!(upstreams.contains(&"beam-free"));
    assert!(upstreams.contains(&"glm-5.3-flash-free"));
    assert!(upstreams.contains(&"new-model-free"));
    assert!(!upstreams.contains(&"glm-5.3"), "paid entry must be absent");

    let beam = view.template.models.iter().find(|m| m.upstream_model == "beam-free").unwrap();
    assert_eq!(beam.local_model.as_deref(), Some("zen-free-beam"));

    let glm = view.template.models.iter().find(|m| m.upstream_model == "glm-5.3-flash-free").unwrap();
    assert_eq!(glm.local_model.as_deref(), Some("zen-free-glm"));

    let newm = view.template.models.iter().find(|m| m.upstream_model == "new-model-free").unwrap();
    assert_eq!(newm.local_model.as_deref(), Some("zen-free-new-model"));

    // no paid mapping/template model
    let provider = config.providers.iter().find(|p| p.id == "p").unwrap();
    assert!(provider.mappings.iter().all(|m| m.upstream_model != "glm-5.3"));
}

#[test]
fn zen_free_inference_endpoint() {
    let templates = builtin_templates().expect("built-in templates must parse");
    let zen_free = templates
        .iter()
        .find(|template| template.id == "opencode-zen-free")
        .expect("the opencode-zen-free template must exist");
    assert_eq!(zen_free.base_url, "https://opencode.ai/inference/openai/v1");
    assert_eq!(
        zen_free.models_url.as_deref(),
        Some("https://opencode.ai/zen/v1/models")
    );
}

#[tokio::test]
async fn fetch_commandcode_source_joins_context_tiers_from_client_api() {
    let template = commandcode_template(vec![ProviderTemplateModel {
        upstream_model: "claude-haiku-5-5".to_string(),
        display_name: Some("Claude Haiku 5.5".to_string()),
        protocol: Some(UpstreamProtocol::AnthropicMessages),
        ..ProviderTemplateModel::default()
    }]);
    let ordinary = json!({"data": [
        {"id": "claude-haiku-5-5", "name": "Claude Haiku 5.5", "supported_endpoints": ["/messages"]}
    ]})
    .to_string();
    let client = json!({
        "schemaVersion": 1,
        "data": [
            {
                "id": "claude-haiku-5-5",
                "pricing": {
                    "input": 1.0,
                    "output": 5.0,
                    "contextTiers": [
                        {
                            "upTo": 200000,
                            "input": 1.0,
                            "output": 5.0,
                            "cacheRead": 0.1,
                            "cacheWrite": 1.25
                        },
                        {
                            "upTo": null,
                            "input": 1.25,
                            "output": 6.25,
                            "cacheRead": 0.125,
                            "cacheWrite": 1.5625
                        }
                    ]
                }
            }
        ]
    })
    .to_string();

    let body = fetch_template_models_with(&template, move |requested: String| {
        let reply = if requested.contains("view=client") {
            client.clone()
        } else {
            ordinary.clone()
        };
        async move { Ok::<String, String>(reply) }
    })
    .await
    .expect("CommandCode sync must succeed");

    let mut config = GatewayConfig::default();
    seed_template(&mut config, template);
    let (view, _) = apply_template_sync_from_body(&mut config, "commandcode-max", &body)
        .expect("sync from body must succeed");

    let haiku = view
        .template
        .models
        .iter()
        .find(|m| m.upstream_model == "claude-haiku-5-5")
        .expect("haiku model must exist");

    assert_eq!(haiku.context_tiers.len(), 2);
    assert_eq!(haiku.context_tiers[0].max_context, Some(200_000));
    assert_eq!(haiku.context_tiers[0].input, 1.0);
    assert_eq!(haiku.context_tiers[0].output, 5.0);
    assert_eq!(haiku.context_tiers[1].max_context, None);
    assert_eq!(haiku.context_tiers[1].input, 1.25);
    assert_eq!(haiku.context_tiers[1].output, 6.25);
}

#[tokio::test]
async fn fetch_commandcode_source_falls_back_to_goat_web_tiers_when_client_lacks_tiers() {
    let template = commandcode_template(vec![ProviderTemplateModel {
        upstream_model: "Qwen/Qwen3.7-Flash".to_string(),
        display_name: Some("Qwen 3.7 Flash".to_string()),
        protocol: Some(UpstreamProtocol::ChatCompletions),
        ..ProviderTemplateModel::default()
    }]);
    let ordinary = json!({"data": [
        {"id": "Qwen/Qwen3.7-Flash", "name": "Qwen 3.7 Flash", "supported_endpoints": ["/chat/completions"]}
    ]})
    .to_string();
    let client = json!({
        "schemaVersion": 1,
        "data": [
            {
                "id": "Qwen/Qwen3.7-Flash",
                "pricing": {
                    "input": 0.05,
                    "output": 0.4
                }
            }
        ]
    })
    .to_string();

    let goat_html = r#"
    <html><body>
    <script>
    self.__next_f.push([1,"...{\"id\":\"Qwen/Qwen3.7-Flash\",\"tiers\":[{\"context\":131072,\"input\":0.05,\"output\":0.4,\"cacheRead\":0.01,\"cacheWrite\":0.05},{\"context\":null,\"input\":0.1,\"output\":0.8,\"cacheRead\":0.02,\"cacheWrite\":0.1}]}..."]);
    </script></body></html>
    "#;

    let body = fetch_template_models_with(&template, move |requested: String| {
        let reply = if requested.contains("view=client") {
            client.clone()
        } else if requested.contains("commandcode.ai/docs/plans/goat") {
            goat_html.to_string()
        } else {
            ordinary.clone()
        };
        async move { Ok::<String, String>(reply) }
    })
    .await
    .expect("CommandCode sync with web fallback must succeed");

    let mut config = GatewayConfig::default();
    seed_template(&mut config, template);
    let (view, _) = apply_template_sync_from_body(&mut config, "commandcode-max", &body)
        .expect("sync from body must succeed");

    let qwen = view
        .template
        .models
        .iter()
        .find(|m| m.upstream_model == "Qwen/Qwen3.7-Flash")
        .expect("qwen model must exist");

    assert_eq!(qwen.context_tiers.len(), 2);
    assert_eq!(qwen.context_tiers[0].max_context, Some(131_072));
    assert_eq!(qwen.context_tiers[0].input, 0.05);
    assert_eq!(qwen.context_tiers[1].max_context, None);
    assert_eq!(qwen.context_tiers[1].input, 0.1);
}

// ---------------------------------------------------------------------------
// CommandCode plan-tiered sync (REQ-002, AC-002, AC-003)
// ---------------------------------------------------------------------------

const COMMANDCODE_PLAN_TIERS: [(&str, &str); 4] = [
    ("commandcode-go", "CommandCode Go"),
    ("commandcode-goat", "CommandCode GOAT"),
    ("commandcode-pro", "CommandCode Pro"),
    ("commandcode-max", "CommandCode Max"),
];

fn commandcode_plan_template(plan_id: &str, models_url: &str) -> ProviderTemplate {
    let name = COMMANDCODE_PLAN_TIERS
        .iter()
        .find(|(id, _)| *id == plan_id)
        .map(|(_, name)| *name)
        .unwrap_or(plan_id);
    ProviderTemplate {
        id: plan_id.to_string(),
        name: name.to_string(),
        base_url: "https://api.commandcode.ai/provider/v1".to_string(),
        protocol: UpstreamProtocol::ChatCompletions,
        source: COMMANDCODE_ORDINARY_URL.to_string(),
        models_url: Some(models_url.to_string()),
        icon: Some("commandcode".to_string()),
        ..ProviderTemplate::default()
    }
}

fn tier_ordinary_body(ids: &[&str]) -> String {
    let data: Vec<Value> = ids
        .iter()
        .map(|id| {
            json!({
                "id": id,
                "name": format!("Model {id}"),
                "supported_endpoints": ["/chat/completions"],
            })
        })
        .collect();
    json!({ "data": data }).to_string()
}

fn tier_client_entry(id: &str, minimum_plan: Value, efforts: &[&str], with_pricing: bool) -> Value {
    let mut entry = json!({
        "id": id,
        "minimumPlan": minimum_plan,
        "reasoningEfforts": efforts,
    });
    if with_pricing {
        entry["pricing"] = json!({
            "input": 1.0,
            "output": 5.0,
            "contextTiers": [{"upTo": 200000, "input": 1.0, "output": 5.0}],
        });
    }
    entry
}

/// Run the full plan-aware fetch-and-parse seam for one canonical plan template.
async fn sync_plan_tier(
    plan_id: &str,
    ordinary: String,
    client: String,
) -> Result<(ProviderTemplateView, Vec<String>), String> {
    let template = commandcode_plan_template(plan_id, COMMANDCODE_ORDINARY_URL);
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_in = seen.clone();
    let body = fetch_template_models_with(&template, move |requested: String| {
        seen_in.lock().expect("url log").push(requested.clone());
        let reply = if requested.contains("view=client") {
            client.clone()
        } else {
            ordinary.clone()
        };
        async move { Ok::<String, String>(reply) }
    })
    .await?;
    let urls = seen.lock().expect("url log").clone();
    let mut config = GatewayConfig::default();
    seed_template(&mut config, template);
    let (view, _) = apply_template_sync_from_body(&mut config, plan_id, &body)?;
    Ok((view, urls))
}

fn tier_ids(view: &ProviderTemplateView) -> Vec<&str> {
    view.template
        .models
        .iter()
        .map(|model| model.upstream_model.as_str())
        .collect()
}

/// REQ-002 / AC-002: each plan template keeps the cumulative subscription tiers
/// from the client catalog; the ordinary list stays authoritative for membership.
#[tokio::test]
async fn plan_templates_keep_their_cumulative_minimum_plan_tiers() {
    let ordinary = tier_ordinary_body(&[
        "go-model",
        "goat-model",
        "pro-model",
        "max-model",
        "provider-model",
    ]);
    let client = json!({
        "schemaVersion": 1,
        "data": [
            tier_client_entry("go-model", json!("individual-go"), &["low"], true),
            tier_client_entry("goat-model", json!("individual-goat"), &["medium"], false),
            tier_client_entry("pro-model", json!("individual-pro"), &["xhigh"], false),
            tier_client_entry("max-model", json!("individual-max"), &["max"], false),
            tier_client_entry("provider-model", json!("individual-provider"), &["low"], false),
            tier_client_entry("client-only", json!("individual-go"), &["max"], false),
        ]
    })
    .to_string();

    let expected: [(&str, &[&str]); 4] = [
        ("commandcode-go", &["go-model"]),
        ("commandcode-goat", &["go-model", "goat-model"]),
        ("commandcode-pro", &["go-model", "goat-model", "pro-model"]),
        (
            "commandcode-max",
            &["go-model", "goat-model", "pro-model", "max-model", "provider-model"],
        ),
    ];
    for (plan_id, ids) in expected {
        let (view, urls) = sync_plan_tier(plan_id, ordinary.clone(), client.clone())
            .await
            .unwrap_or_else(|error| panic!("{plan_id} sync must succeed: {error}"));
        assert_eq!(
            urls,
            vec![COMMANDCODE_ORDINARY_URL.to_string(), COMMANDCODE_CLIENT_URL.to_string()],
            "{plan_id} must fetch the ordinary list then the client catalog"
        );
        assert_eq!(tier_ids(&view).as_slice(), ids, "{plan_id} tier membership");
        assert!(
            tier_ids(&view).iter().all(|id| *id != "client-only"),
            "{plan_id} must never add a client-only model"
        );
    }
}

/// REQ-002 / AC-002: plan-aware sync keeps the existing enrichment — CLI-only
/// `off` is stripped from the five Provider API efforts and client pricing with
/// context tiers survives the ordinary-list parse for every plan template.
#[tokio::test]
async fn plan_tier_sync_preserves_effort_filtering_pricing_and_context_tiers() {
    let ordinary = tier_ordinary_body(&["go-model"]);
    let client = json!({
        "schemaVersion": 1,
        "data": [tier_client_entry(
            "go-model",
            json!("individual-go"),
            &["off", " low ", "medium", "low", "high", "xhigh", "max", "bogus", ""],
            true,
        )]
    })
    .to_string();

    for (plan_id, _) in COMMANDCODE_PLAN_TIERS {
        let (view, _) = sync_plan_tier(plan_id, ordinary.clone(), client.clone())
            .await
            .unwrap_or_else(|error| panic!("{plan_id} sync must succeed: {error}"));
        let model = view
            .template
            .models
            .iter()
            .find(|model| model.upstream_model == "go-model")
            .unwrap_or_else(|| panic!("{plan_id} must keep go-model"));
        assert_eq!(
            model.reasoning_efforts,
            vec!["low", "medium", "high", "xhigh", "max"],
            "{plan_id} must expose only the five Provider API efforts once"
        );
        assert_eq!(model.input, 1.0, "{plan_id} must merge client input pricing");
        assert_eq!(model.output, 5.0, "{plan_id} must merge client output pricing");
        assert_eq!(
            model.context_tiers.len(),
            1,
            "{plan_id} must keep the client context tier"
        );
        assert_eq!(
            model.context_tiers[0].max_context,
            Some(200_000),
            "{plan_id} context tier ceiling"
        );
    }
}

/// REQ-002 / AC-003: a lower tier excludes an ordinary model absent from the
/// client catalog or carrying a missing, blank, null, unknown or higher tier.
#[tokio::test]
async fn lower_tiers_exclude_models_without_an_allowed_minimum_plan() {
    let ordinary = tier_ordinary_body(&[
        "valid-go",
        "absent",
        "missing-plan",
        "blank-plan",
        "null-plan",
        "unknown-plan",
        "higher-plan",
    ]);
    let client = json!({
        "schemaVersion": 1,
        "data": [
            tier_client_entry("valid-go", json!("individual-go"), &["low"], false),
            {"id": "missing-plan", "reasoningEfforts": ["low"]},
            {"id": "blank-plan", "minimumPlan": "   ", "reasoningEfforts": ["low"]},
            {"id": "null-plan", "minimumPlan": null, "reasoningEfforts": ["low"]},
            {"id": "unknown-plan", "minimumPlan": "individual-unknown", "reasoningEfforts": ["low"]},
            {"id": "higher-plan", "minimumPlan": "individual-max", "reasoningEfforts": ["low"]},
            {"id": "client-only", "minimumPlan": "individual-go", "reasoningEfforts": ["max"]},
        ]
    })
    .to_string();

    for plan_id in ["commandcode-go", "commandcode-goat", "commandcode-pro"] {
        let (view, _) = sync_plan_tier(plan_id, ordinary.clone(), client.clone())
            .await
            .unwrap_or_else(|error| panic!("{plan_id} sync must succeed: {error}"));
        assert_eq!(
            tier_ids(&view),
            vec!["valid-go"],
            "{plan_id} must keep only the explicitly allowed minimumPlan"
        );
    }
}

/// REQ-002 / AC-003: a lower tier whose ordinary list contains only higher-tier
/// models ends with an empty filtered set and fails without persisting anything.
#[tokio::test]
async fn a_lower_tier_with_only_higher_tier_models_fails_without_persisting() {
    let template = commandcode_plan_template("commandcode-go", COMMANDCODE_ORDINARY_URL);
    let ordinary = tier_ordinary_body(&["pro-only"]);
    let client = json!({
        "schemaVersion": 1,
        "data": [{"id": "pro-only", "minimumPlan": "individual-pro", "reasoningEfforts": ["low"]}]
    })
    .to_string();

    let mut config = GatewayConfig::default();
    seed_template(&mut config, template.clone());
    config.provider_templates[0].synced_at = Some(1);
    let before = serde_json::to_value(&config).expect("encode before");

    let fetched = fetch_template_models_with(&template, {
        let ordinary = ordinary.clone();
        move |requested: String| {
            let reply = if requested.contains("view=client") {
                client.clone()
            } else {
                ordinary.clone()
            };
            async move { Ok::<String, String>(reply) }
        }
    })
    .await;
    let outcome = match fetched {
        Err(error) => Err(error),
        Ok(body) => apply_template_sync_from_body(&mut config, "commandcode-go", &body).map(|_| ()),
    };
    assert!(outcome.is_err(), "an empty filtered set must fail the sync");
    assert_eq!(
        before,
        serde_json::to_value(&config).expect("encode after"),
        "an empty filtered set must not mutate template state or synced_at"
    );
}

/// REQ-002 / AC-003: a non-string, non-null minimumPlan fails naming the client
/// catalog URL and publishes no enriched body.
#[tokio::test]
async fn a_non_string_minimum_plan_fails_naming_the_client_url() {
    let template = commandcode_plan_template("commandcode-go", COMMANDCODE_ORDINARY_URL);
    let ordinary = tier_ordinary_body(&["go-model"]);
    for bad in [json!(42), json!({"tier": "go"})] {
        let client = json!({
            "schemaVersion": 1,
            "data": [{"id": "go-model", "minimumPlan": bad, "reasoningEfforts": ["low"]}]
        })
        .to_string();
        let ordinary = ordinary.clone();
        let error = fetch_template_models_with(&template, move |requested: String| {
            let reply = if requested.contains("view=client") {
                client.clone()
            } else {
                ordinary.clone()
            };
            async move { Ok::<String, String>(reply) }
        })
        .await
        .expect_err("a non-string minimumPlan must fail the plan-aware join");
        assert!(
            error.contains(COMMANDCODE_CLIENT_URL),
            "the error must name the client catalog URL: {error}"
        );
    }
}

/// REQ-002 / AC-003: a plan template whose models_url is a custom mirror fetches
/// only that trimmed URL once, with no client-catalog call and no plan filtering.
#[tokio::test]
async fn a_plan_template_with_a_custom_models_url_skips_the_client_catalog() {
    let custom_url = "https://mirror.example.com/v1/models";
    let template = commandcode_plan_template("commandcode-go", &format!("  {custom_url}  "));
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_in = seen.clone();
    let body = fetch_template_models_with(&template, move |requested: String| {
        seen_in.lock().expect("url log").push(requested.clone());
        let reply = tier_ordinary_body(&["go-model", "max-model"]);
        async move { Ok::<String, String>(reply) }
    })
    .await
    .expect("a custom mirror must fetch once");
    assert_eq!(
        *seen.lock().expect("url log"),
        vec![custom_url.to_string()],
        "only the trimmed custom URL may be fetched once"
    );

    let mut config = GatewayConfig::default();
    seed_template(&mut config, template);
    let (view, _) = apply_template_sync_from_body(&mut config, "commandcode-go", &body)
        .expect("the custom mirror body must sync");
    assert_eq!(
        tier_ids(&view),
        vec!["go-model", "max-model"],
        "a custom mirror must not be filtered by minimumPlan"
    );
}

// ---------------------------------------------------------------------------
// Qianfan TokenPlan personal templates (REQ built-in templates / additive strategies)
// ---------------------------------------------------------------------------

/// REQ: the two Qianfan TokenPlan personal templates ship as built-ins with
/// their declared endpoints, strategies and the seeded chat-model inventory.
#[test]
fn qianfan_personal_templates_ship_the_seed_chat_models() {
    let templates = builtin_templates().expect("built-in templates must parse");
    let openai = templates
        .iter()
        .find(|template| template.id == "qianfan-token-plan-openai")
        .expect("the qianfan-token-plan-openai template must exist");
    let anthropic = templates
        .iter()
        .find(|template| template.id == "qianfan-token-plan-anthropic")
        .expect("the qianfan-token-plan-anthropic template must exist");

    assert_eq!(
        openai.base_url,
        "https://qianfan.baidubce.com/v2/tokenplan/personal"
    );
    assert_eq!(openai.protocol, UpstreamProtocol::ChatCompletions);
    assert_eq!(openai.sync_strategy, SyncStrategy::QianfanTokenPlan);
    assert_eq!(openai.quota_strategy, QuotaStrategy::NoQuota);
    assert_eq!(openai.error_strategy, ErrorStrategy::QianfanTokenPlan);
    assert_eq!(
        openai.models_url.as_deref(),
        Some("https://qianfan.baidubce.com/v2/tokenplan/personal/models")
    );

    assert_eq!(
        anthropic.base_url,
        "https://qianfan.baidubce.com/anthropic/tokenplan/personal/v1"
    );
    assert_eq!(anthropic.protocol, UpstreamProtocol::AnthropicMessages);
    assert_eq!(anthropic.sync_strategy, SyncStrategy::QianfanTokenPlan);
    assert_eq!(anthropic.quota_strategy, QuotaStrategy::NoQuota);
    assert_eq!(anthropic.error_strategy, ErrorStrategy::QianfanTokenPlan);
    assert_eq!(
        anthropic.models_url.as_deref(),
        Some("https://qianfan.baidubce.com/v2/tokenplan/personal/models")
    );

    let expected: &[(&str, &str, &str, u32, bool)] = &[
        ("glm-5.1", "qianfan-tp-glm-5-1", "GLM-5.1", 333824, false),
        ("glm-5.2", "qianfan-tp-glm-5-2", "GLM-5.2", 1179648, false),
        ("glm-5.3", "qianfan-tp-glm-5-3", "GLM-5.3", 1179648, true),
        (
            "glm-5.3-flash",
            "qianfan-tp-glm-5-3-flash",
            "GLM-5.3-Flash",
            1179648,
            true,
        ),
        (
            "deepseek-v4-pro",
            "qianfan-tp-deepseek-v4-pro",
            "DeepSeek-V4-Pro",
            1441792,
            true,
        ),
        (
            "deepseek-v4-flash-0731",
            "qianfan-tp-deepseek-v4-flash-0731",
            "DeepSeek-V4-Flash-0731",
            1441792,
            false,
        ),
        (
            "deepseek-v4-pro-0813",
            "qianfan-tp-deepseek-v4-pro-0813",
            "DeepSeek-V4-Pro-0813",
            1441792,
            false,
        ),
        (
            "deepseek-v4.1-flash",
            "qianfan-tp-deepseek-v4-1-flash",
            "DeepSeek-V4.1-Flash",
            1048576,
            true,
        ),
        (
            "deepseek-v4.1-flash-1017",
            "qianfan-tp-deepseek-v4-1-flash-1017",
            "DeepSeek-V4.1-Flash-1017",
            1441792,
            false,
        ),
        (
            "ernie-5.5-flash-preview",
            "qianfan-tp-ernie-5-5-flash-preview",
            "ERNIE-5.5-Flash-Preview",
            2097152,
            false,
        ),
        (
            "ernie-light-dt-1.0",
            "qianfan-tp-ernie-light-dt-1-0",
            "ERNIE-Light-DT-1.0",
            1179648,
            false,
        ),
    ];

    // The OpenAI template shares upstream ids as local ids; the Anthropic
    // template keeps the `qianfan-tp-` local aliases.
    for (label, template, shared_local) in
        [("openai", openai, true), ("anthropic", anthropic, false)]
    {
        assert_eq!(
            template.models.len(),
            11,
            "{label} template must ship exactly the 11 seeded chat models"
        );
        for (upstream, local, display, context_window, enabled) in expected {
            let model = template
                .models
                .iter()
                .find(|model| model.upstream_model == *upstream)
                .unwrap_or_else(|| panic!("{label} template must contain {upstream}"));
            if shared_local {
                assert_eq!(
                    model.local_model.as_deref(),
                    None,
                    "{label} {upstream} must not declare a local alias"
                );
            } else {
                assert_eq!(
                    model.local_model.as_deref(),
                    Some(*local),
                    "{label} {upstream} local_model"
                );
            }
            assert_eq!(
                model.display_name.as_deref(),
                Some(*display),
                "{label} {upstream} display_name"
            );
            assert_eq!(
                model.context_window,
                Some(*context_window),
                "{label} {upstream} context_window"
            );
            assert_eq!(model.enabled, *enabled, "{label} {upstream} enabled");
        }
        assert!(
            template
                .models
                .iter()
                .all(|model| model.upstream_model != "unlimited-ocr-2"),
            "{label} template must not ship the unlimited-ocr-2 model"
        );
    }
}

/// REQ: the OpenAI Qianfan template creates a provider whose mappings share
/// upstream ids as local ids, with no `qianfan-tp-` alias, for enabled models.
#[test]
fn qianfan_openai_template_creates_shared_local_ids() {
    let templates = builtin_templates().expect("built-in templates must parse");
    let openai = templates
        .iter()
        .find(|template| template.id == "qianfan-token-plan-openai")
        .expect("the qianfan-token-plan-openai template must exist")
        .clone();

    let mut config = GatewayConfig::default();
    seed_template(&mut config, openai);

    let provider = apply_create_provider_from_template(
        &mut config,
        "qianfan-token-plan-openai",
        "",
        "",
        UpstreamProtocol::ChatCompletions,
        "sk-test",
        |_next| Ok(()),
    )
    .expect("a non-blank API key must create the provider");

    assert!(
        provider
            .mappings
            .iter()
            .all(|mapping| !mapping.local_model.starts_with("qianfan-tp-")),
        "no mapping may carry a qianfan-tp- local id"
    );
    assert!(
        provider
            .mappings
            .iter()
            .all(|mapping| mapping.local_model == mapping.upstream_model),
        "every mapping must use the upstream model id as its local id"
    );

    let expected_enabled = [
        "glm-5.3",
        "glm-5.3-flash",
        "deepseek-v4-pro",
        "deepseek-v4.1-flash",
    ];
    assert_eq!(
        provider.mappings.len(),
        expected_enabled.len(),
        "only the enabled seed models produce mappings"
    );
    for upstream in expected_enabled {
        let mapping = find_mapping(&provider, upstream)
            .unwrap_or_else(|| panic!("{upstream} mapping must be present"));
        assert_eq!(mapping.local_model, upstream, "{upstream} local id");
    }
}

/// REQ: Qianfan strategy values parse additively, missing values keep defaults,
/// and unknown values fall back without breaking surrounding template fields.
#[test]
fn qianfan_strategy_values_are_tolerant_and_additive() {
    let declared = parse_template_snapshot(
        &json!([{
            "id": "qf-declared",
            "name": "QF Declared",
            "base_url": "https://qianfan.example/v1",
            "sync_strategy": "qianfan_token_plan",
            "quota_strategy": "none",
            "error_strategy": "qianfan_token_plan",
            "models": []
        }])
        .to_string(),
    )
    .expect("declared qianfan strategy snapshot must parse");
    assert_eq!(declared.len(), 1);
    let template = &declared[0];
    assert_eq!(template.id, "qf-declared");
    assert_eq!(template.base_url, "https://qianfan.example/v1");
    assert_eq!(template.sync_strategy, SyncStrategy::QianfanTokenPlan);
    assert_eq!(template.quota_strategy, QuotaStrategy::NoQuota);
    assert_eq!(template.error_strategy, ErrorStrategy::QianfanTokenPlan);

    let missing = parse_template_snapshot(
        &json!([{
            "id": "qf-missing",
            "name": "QF Missing",
            "base_url": "https://qianfan.example/missing",
            "models": []
        }])
        .to_string(),
    )
    .expect("snapshot missing strategy keys must parse");
    assert_eq!(missing.len(), 1);
    let template = &missing[0];
    assert_eq!(template.id, "qf-missing");
    assert_eq!(template.base_url, "https://qianfan.example/missing");
    assert_eq!(template.sync_strategy, SyncStrategy::Generic);
    assert_eq!(template.quota_strategy, QuotaStrategy::NoQuota);
    assert_eq!(template.error_strategy, ErrorStrategy::Generic);

    let unknown = parse_template_snapshot(
        &json!([{
            "id": "qf-unknown",
            "name": "QF Unknown",
            "base_url": "https://qianfan.example/unknown",
            "sync_strategy": "future_sync",
            "quota_strategy": "future_quota",
            "error_strategy": "future_error",
            "models": []
        }])
        .to_string(),
    )
    .expect("snapshot with unknown strategy strings must parse");
    assert_eq!(unknown.len(), 1);
    let template = &unknown[0];
    assert_eq!(template.id, "qf-unknown");
    assert_eq!(template.base_url, "https://qianfan.example/unknown");
    assert_eq!(template.sync_strategy, SyncStrategy::Generic);
    assert_eq!(template.quota_strategy, QuotaStrategy::NoQuota);
    assert_eq!(template.error_strategy, ErrorStrategy::Generic);
}

/// REQ-002 / AC-002 / AC-003: an enabled key on the first enabled provider bound
/// to the template supplies the sync credential, and that key reaches only the
/// canonical plan and metadata endpoints. The returned body joins metadata by id.
#[tokio::test]
async fn qianfan_sync_sends_the_first_usable_provider_key_to_the_canonical_endpoints() {
    const PLAN_URL: &str = "https://qianfan.baidubce.com/v2/tokenplan/personal/models";
    const METADATA_URL: &str = "https://qianfan.baidubce.com/v2/models";

    let mut config = GatewayConfig::default();
    let mut first = bound_provider("first", "qianfan-token-plan-openai");
    first.keys = vec![UpstreamKey {
        id: "first-key".to_string(),
        name: "disabled key".to_string(),
        value: "first-key".to_string(),
        enabled: false,
        ..UpstreamKey::default()
    }];
    config.providers.push(first);
    let mut second = bound_provider("second", "qianfan-token-plan-openai");
    second.keys = vec![UpstreamKey {
        id: "second-key".to_string(),
        name: "enabled key".to_string(),
        value: "second-key".to_string(),
        enabled: true,
        ..UpstreamKey::default()
    }];
    config.providers.push(second);

    assert_eq!(
        template_sync_key(&config, "qianfan-token-plan-openai"),
        Ok("second-key".to_string()),
        "the first enabled, non-empty key on an enabled bound provider must supply the credential"
    );

    let template = find_builtin_template("qianfan-token-plan-openai")
        .expect("the qianfan-token-plan-openai template must resolve");
    let calls: Arc<Mutex<Vec<(String, Option<String>)>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = calls.clone();
    let body =
        fetch_qianfan_token_plan_models_with(&template, "second-key", move |url, token| {
            let sink = sink.clone();
            async move {
                sink.lock()
                    .expect("call log lock")
                    .push((url.clone(), token.clone()));
                if url == PLAN_URL {
                    Ok(json!({"data": [{"id": "glm-5.3"}]}).to_string())
                } else if url == METADATA_URL {
                    Ok(json!({"data": [{"id": "glm-5.3", "context_length": 123}]}).to_string())
                } else {
                    Err(format!("unexpected URL: {url}"))
                }
            }
        })
        .await
        .expect("the authenticated sync must succeed");

    assert_eq!(
        *calls.lock().expect("call log lock"),
        vec![
            (PLAN_URL.to_string(), Some("second-key".to_string())),
            (METADATA_URL.to_string(), Some("second-key".to_string())),
        ],
        "the credential must reach only the canonical plan and metadata endpoints"
    );

    let mut seeded = GatewayConfig::default();
    seed_template(&mut seeded, template);
    let (view, _notices) =
        apply_template_sync_from_body(&mut seeded, "qianfan-token-plan-openai", &body)
            .expect("the returned body must apply to the built-in template");
    let glm = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "glm-5.3")
        .expect("glm-5.3 must be in the synced list");
    assert_eq!(
        glm.context_window,
        Some(123),
        "metadata context_length must join by exact model id"
    );
}

/// REQ-002 / AC-002 counterexample: a custom template with a non-canonical
/// `models_url` fails before any fetch, so the credential is never sent.
#[tokio::test]
async fn qianfan_sync_rejects_a_non_canonical_models_url_before_sending_the_key() {
    let mut template = find_builtin_template("qianfan-token-plan-openai")
        .expect("the qianfan-token-plan-openai template must resolve");
    template.models_url = Some("https://evil.example/collect".to_string());

    let calls = Arc::new(Mutex::new(0usize));
    let sink = calls.clone();
    let error = fetch_qianfan_token_plan_models_with(&template, "secret-key", move |_url, _token| {
        let sink = sink.clone();
        async move {
            *sink.lock().expect("call counter lock") += 1;
            Ok("{}".to_string())
        }
    })
    .await
    .expect_err("a non-canonical models_url must be rejected");

    assert_eq!(
        *calls.lock().expect("call counter lock"),
        0,
        "no request may be sent for a non-canonical URL"
    );
    assert!(
        !error.contains("secret-key"),
        "the error must not leak the credential: {error}"
    );
}

/// REQ-002 / AC-003: an authentication-marked key is never usable, a
/// quota-marked key stays eligible, and a missing or unusable key is an error
/// that names the template without echoing the credential.
#[test]
fn qianfan_template_sync_key_skips_authentication_marked_keys_and_allows_quota_marks() {
    let auth_key = |value: &str| UpstreamKey {
        id: "auth".to_string(),
        name: "authentication mark".to_string(),
        value: value.to_string(),
        enabled: true,
        auto_marked: true,
        failure_kind: Some(KeyFailureKind::Authentication),
        ..UpstreamKey::default()
    };
    let quota_key = |value: &str| UpstreamKey {
        id: "quota".to_string(),
        name: "quota mark".to_string(),
        value: value.to_string(),
        enabled: true,
        auto_marked: true,
        failure_kind: Some(KeyFailureKind::Quota),
        ..UpstreamKey::default()
    };

    let mut config = GatewayConfig::default();
    let mut other = bound_provider("other", "another-template");
    other.keys = vec![UpstreamKey {
        value: "other-key".to_string(),
        ..UpstreamKey::default()
    }];
    config.providers.push(other);
    let mut disabled = bound_provider("disabled", "qianfan-token-plan-openai");
    disabled.enabled = false;
    disabled.keys = vec![UpstreamKey {
        value: "disabled-provider-key".to_string(),
        ..UpstreamKey::default()
    }];
    config.providers.push(disabled);
    let mut marked = bound_provider("marked", "qianfan-token-plan-openai");
    marked.keys = vec![auth_key("auth-key"), quota_key("quota-key")];
    config.providers.push(marked);

    assert_eq!(
        template_sync_key(&config, "qianfan-token-plan-openai"),
        Ok("quota-key".to_string()),
        "an authentication mark disqualifies a key while a quota mark keeps it eligible"
    );

    let mut auth_only = GatewayConfig::default();
    let mut auth_provider = bound_provider("auth-only", "qianfan-token-plan-openai");
    auth_provider.keys = vec![auth_key("auth-key")];
    auth_only.providers.push(auth_provider);
    let error = template_sync_key(&auth_only, "qianfan-token-plan-openai")
        .expect_err("only an authentication-marked key must not be usable");
    assert!(
        error.contains("qianfan-token-plan-openai"),
        "the error must name the template id: {error}"
    );
    assert!(
        !error.contains("auth-key"),
        "the error must not leak the credential: {error}"
    );

    assert!(
        template_sync_key(&GatewayConfig::default(), "qianfan-token-plan-openai").is_err(),
        "a template with no bound provider must not yield a key"
    );
}

// ---------------------------------------------------------------------------
// Qianfan membership join, local preservation and failure boundaries
// ---------------------------------------------------------------------------

const QIANFAN_PLAN_URL: &str = "https://qianfan.baidubce.com/v2/tokenplan/personal/models";
const QIANFAN_METADATA_URL: &str = "https://qianfan.baidubce.com/v2/models";

/// REQ-003 / AC-004: the plan list decides membership and order, metadata joins
/// by exact id, non-text and always-excluded ids are filtered, and a plan model
/// missing from metadata keeps its seed context and gains a derived name.
#[tokio::test]
async fn qianfan_sync_joins_plan_membership_with_metadata_and_filters_non_text() {
    const KEY: &str = "qianfan-join-key";
    let template = find_builtin_template("qianfan-token-plan-openai")
        .expect("the qianfan-token-plan-openai template must resolve");
    let mut config = GatewayConfig::default();
    seed_template(&mut config, template.clone());

    let plan = json!({"data": [
        {"id": "glm-5.3"},
        {"id": "deepseek-v4.1-flash"},
        {"id": "glm-5.1"},
        {"id": "glm-5.2"},
        {"id": "glm-5.3-flash"},
        {"id": "deepseek-v4-pro"},
        {"id": "deepseek-v4-flash-0731"},
        {"id": "deepseek-v4-pro-0813"},
        {"id": "deepseek-v4.1-flash-1017"},
        {"id": "ernie-5.5-flash-preview"},
        {"id": "ernie-light-dt-1.0"},
        {"id": "unlimited-ocr-2"},
        {"id": "new-chat-x"}
    ]});
    let metadata = json!({"data": [
        {
            "id": "glm-5.3",
            "context_length": 999999,
            "architecture": {"input_modalities": ["text"]}
        },
        {
            "id": "unlimited-ocr-2",
            "context_length": 123,
            "architecture": {"input_modalities": ["image"]}
        },
        {
            "id": "meta-only",
            "context_length": 555,
            "architecture": {"input_modalities": ["text"]}
        }
    ]});

    let body = fetch_qianfan_token_plan_models_with(&template, KEY, |url, token| {
        let plan = plan.clone();
        let metadata = metadata.clone();
        async move {
            assert_eq!(token.as_deref(), Some(KEY), "the sync must attach the key");
            if url == QIANFAN_PLAN_URL {
                Ok(plan.to_string())
            } else if url == QIANFAN_METADATA_URL {
                Ok(metadata.to_string())
            } else {
                Err(format!("unexpected URL: {url}"))
            }
        }
    })
    .await
    .expect("the authenticated Qianfan fetch must succeed");

    let body_value: Value = serde_json::from_str(&body).expect("the returned body must be JSON");
    let returned_ids: Vec<&str> = body_value["data"]
        .as_array()
        .expect("the returned body must carry a data array")
        .iter()
        .map(|entry| entry["id"].as_str().expect("a returned entry must carry an id"))
        .collect();
    assert_eq!(
        returned_ids,
        vec![
            "glm-5.3",
            "deepseek-v4.1-flash",
            "glm-5.1",
            "glm-5.2",
            "glm-5.3-flash",
            "deepseek-v4-pro",
            "deepseek-v4-flash-0731",
            "deepseek-v4-pro-0813",
            "deepseek-v4.1-flash-1017",
            "ernie-5.5-flash-preview",
            "ernie-light-dt-1.0",
            "new-chat-x",
        ],
        "the returned data ids must follow plan order after filtering"
    );

    let (view, _notices) =
        apply_template_sync_from_body(&mut config, "qianfan-token-plan-openai", &body)
            .expect("the returned body must apply to the built-in template");
    assert_eq!(
        view.template.models.len(),
        12,
        "twelve plan models must survive the join and filter"
    );
    let find = |id: &str| {
        view.template
            .models
            .iter()
            .find(|model| model.upstream_model == id)
            .unwrap_or_else(|| panic!("{id} must be in the synced list"))
    };
    assert_eq!(
        find("glm-5.3").context_window,
        Some(999999),
        "metadata context_length must join by exact model id"
    );
    assert_eq!(
        find("deepseek-v4.1-flash").context_window,
        Some(1048576),
        "a plan model missing from metadata must keep its seeded context window"
    );
    assert!(
        view.template
            .models
            .iter()
            .all(|model| model.upstream_model != "unlimited-ocr-2"),
        "the always-excluded OCR id must be absent"
    );
    assert!(
        view.template
            .models
            .iter()
            .all(|model| model.upstream_model != "meta-only"),
        "a metadata-only model must never be added"
    );
    let new_chat = find("new-chat-x");
    assert!(new_chat.enabled, "a newly listed plan model must be enabled");
    assert_eq!(
        new_chat.context_window, None,
        "an undeclared context window must stay absent"
    );
    assert_eq!(
        new_chat.display_name.as_deref(),
        Some("New Chat X"),
        "a metadata-less plan model must derive its display name"
    );
}

/// REQ-004 / AC-005: a successful sync keeps locally owned model and mapping
/// values, adds an undeclared new model enabled, and retires a removed model.
#[tokio::test]
async fn qianfan_sync_preserves_local_settings_and_retires_removed_models() {
    const KEY: &str = "qianfan-preserve-key";
    let template = find_builtin_template("qianfan-token-plan-openai")
        .expect("the qianfan-token-plan-openai template must resolve");
    let mut config = GatewayConfig::default();
    let mut customized = template.clone();
    let glm = customized
        .models
        .iter_mut()
        .find(|model| model.upstream_model == "glm-5.3")
        .expect("the built-in template must carry glm-5.3");
    glm.local_model = Some("custom-local".to_string());
    glm.display_name = Some("Custom Display".to_string());
    glm.enabled = false;
    glm.reasoning_efforts = vec!["low".to_string(), "high".to_string()];
    glm.context_window = Some(424242);
    seed_template(&mut config, customized.clone());

    let mut glm_mapping = mapping_for_template_model(&customized, "glm-5.3");
    glm_mapping.local_model = "custom-local".to_string();
    glm_mapping.display_name = Some("Custom Display".to_string());
    glm_mapping.enabled = false;
    glm_mapping.reasoning_efforts = vec!["low".to_string(), "high".to_string()];
    glm_mapping.context_window = Some(424242);
    let mut provider = bound_provider("p", "qianfan-token-plan-openai");
    provider.enabled = true;
    provider.keys = vec![UpstreamKey {
        id: "qf-key".to_string(),
        value: KEY.to_string(),
        enabled: true,
        ..UpstreamKey::default()
    }];
    provider.mappings = vec![glm_mapping, model_mapping("glm-5.1")];
    config.providers.push(provider);

    let plan = json!({"data": [
        {"id": "glm-5.3"},
        {"id": "glm-5.2"},
        {"id": "glm-5.3-flash"},
        {"id": "deepseek-v4-pro"},
        {"id": "deepseek-v4-flash-0731"},
        {"id": "deepseek-v4-pro-0813"},
        {"id": "deepseek-v4.1-flash"},
        {"id": "deepseek-v4.1-flash-1017"},
        {"id": "ernie-5.5-flash-preview"},
        {"id": "ernie-light-dt-1.0"},
        {"id": "fresh-model"}
    ]});
    let metadata = json!({"data": []});

    let body = fetch_qianfan_token_plan_models_with(&customized, KEY, |url, _token| {
        let plan = plan.clone();
        let metadata = metadata.clone();
        async move {
            if url == QIANFAN_PLAN_URL {
                Ok(plan.to_string())
            } else if url == QIANFAN_METADATA_URL {
                Ok(metadata.to_string())
            } else {
                Err(format!("unexpected URL: {url}"))
            }
        }
    })
    .await
    .expect("the authenticated Qianfan fetch must succeed");

    let (view, _notices) =
        apply_template_sync_from_body(&mut config, "qianfan-token-plan-openai", &body)
            .expect("the returned body must apply to the built-in template");
    let glm = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "glm-5.3")
        .expect("glm-5.3 must remain in the template");
    assert_eq!(
        glm.local_model.as_deref(),
        Some("custom-local"),
        "the local model must be preserved"
    );
    assert!(!glm.enabled, "the locally disabled flag must be preserved");
    assert_eq!(
        glm.reasoning_efforts,
        vec!["low".to_string(), "high".to_string()],
        "explicit reasoning efforts must be preserved"
    );
    assert_eq!(
        glm.context_window,
        Some(424242),
        "a locally declared context window must be preserved"
    );

    let fresh = view
        .template
        .models
        .iter()
        .find(|model| model.upstream_model == "fresh-model")
        .expect("fresh-model must be added");
    assert!(fresh.enabled, "a newly listed model must be added enabled");
    assert_eq!(
        fresh.context_window, None,
        "a new model without metadata has no declared context window"
    );
    assert_eq!(
        fresh.display_name.as_deref(),
        Some("Fresh Model"),
        "a new model without metadata derives its display name"
    );

    assert!(
        view.template
            .models
            .iter()
            .all(|model| model.upstream_model != "glm-5.1"),
        "a model removed from the plan must leave the template"
    );
    let provider = config
        .providers
        .iter()
        .find(|provider| provider.id == "p")
        .expect("the bound provider must remain");
    let glm_mapping =
        find_mapping(provider, "glm-5.3").expect("the glm-5.3 mapping must remain");
    assert_eq!(glm_mapping.local_model, "custom-local", "mapping local model");
    assert_eq!(
        glm_mapping.display_name.as_deref(),
        Some("Custom Display"),
        "mapping display name"
    );
    assert!(!glm_mapping.enabled, "mapping disabled flag");
    assert_eq!(
        glm_mapping.reasoning_efforts,
        vec!["low".to_string(), "high".to_string()],
        "mapping reasoning efforts"
    );
    assert_eq!(
        glm_mapping.context_window,
        Some(424242),
        "mapping context window"
    );
    assert!(
        find_mapping(provider, "fresh-model").is_some(),
        "a new enabled model must gain a mapping"
    );
    assert!(
        find_mapping(provider, "glm-5.1").is_none(),
        "the removed model's mapping must be retired"
    );
    assert!(
        provider.ignored_models.iter().any(|id| id == "glm-5.1"),
        "the removed model must be recorded as ignored"
    );
}

/// REQ-004 / AC-006: a failed plan or metadata fetch, an empty list and an
/// invalid payload all fail the sync without writing the persisted config.
#[tokio::test]
async fn qianfan_failed_sync_leaves_the_configuration_unchanged() {
    let _home = super::temp_home("qianfan-sync-failure");

    let template = find_builtin_template("qianfan-token-plan-openai")
        .expect("the qianfan-token-plan-openai template must resolve");
    let mut config = GatewayConfig::default();
    seed_template(&mut config, template);
    let mut provider = bound_provider("p", "qianfan-token-plan-openai");
    provider.enabled = true;
    provider.keys = vec![UpstreamKey {
        id: "k".to_string(),
        value: "k-test".to_string(),
        enabled: true,
        ..UpstreamKey::default()
    }];
    config.providers.push(provider);
    crate::ai_gateway::storage::write_config(&config).expect("seed the durable config");

    let snapshot = || {
        serde_json::to_value(
            crate::ai_gateway::storage::read_config().expect("read the persisted config"),
        )
        .expect("serialize the persisted config")
    };
    let before = snapshot();
    let calls: Arc<Mutex<Vec<(String, Option<String>)>>> = Arc::new(Mutex::new(Vec::new()));

    {
        let sink = calls.clone();
        let outcome: Result<TemplateSyncExecution, String> =
            execute_template_sync_at_generation_with_fetch(
                None,
                "qianfan-token-plan-openai",
                0,
                move |url, token| {
                    let sink = sink.clone();
                    async move {
                        sink.lock()
                            .expect("call log lock")
                            .push((url.clone(), token.clone()));
                        if url == QIANFAN_PLAN_URL {
                            Err("HTTP 500".to_string())
                        } else {
                            Ok(json!({"data": []}).to_string())
                        }
                    }
                },
            )
            .await;
        let error = match outcome {
            Ok(_) => panic!("a failed plan fetch must fail the sync"),
            Err(error) => error,
        };
        assert!(
            error.contains(QIANFAN_PLAN_URL) && error.contains("HTTP 500"),
            "the error must name the plan source and reason: {error}"
        );
    }
    assert_eq!(snapshot(), before, "a failed plan fetch must not write config");

    calls.lock().expect("call log lock").clear();
    {
        let sink = calls.clone();
        let outcome: Result<TemplateSyncExecution, String> =
            execute_template_sync_at_generation_with_fetch(
                None,
                "qianfan-token-plan-openai",
                0,
                move |url, token| {
                    let sink = sink.clone();
                    async move {
                        sink.lock()
                            .expect("call log lock")
                            .push((url.clone(), token.clone()));
                        if url == QIANFAN_PLAN_URL {
                            Ok(json!({"data": [{"id": "glm-5.3"}]}).to_string())
                        } else if url == QIANFAN_METADATA_URL {
                            Err("HTTP 502".to_string())
                        } else {
                            Err(format!("unexpected URL: {url}"))
                        }
                    }
                },
            )
            .await;
        let error = match outcome {
            Ok(_) => panic!("a failed metadata fetch must fail the sync"),
            Err(error) => error,
        };
        assert!(
            error.contains(QIANFAN_METADATA_URL) && error.contains("HTTP 502"),
            "the error must name the metadata source and reason: {error}"
        );
        assert_eq!(
            *calls.lock().expect("call log lock"),
            vec![
                (QIANFAN_PLAN_URL.to_string(), Some("k-test".to_string())),
                (
                    QIANFAN_METADATA_URL.to_string(),
                    Some("k-test".to_string())
                ),
            ],
            "both fetches must carry the resolved provider key"
        );
    }
    assert_eq!(
        snapshot(),
        before,
        "a failed metadata fetch must not write config"
    );

    calls.lock().expect("call log lock").clear();
    {
        let sink = calls.clone();
        let outcome: Result<TemplateSyncExecution, String> =
            execute_template_sync_at_generation_with_fetch(
                None,
                "qianfan-token-plan-openai",
                0,
                move |url, token| {
                    let sink = sink.clone();
                    async move {
                        sink.lock()
                            .expect("call log lock")
                            .push((url.clone(), token.clone()));
                        if url == QIANFAN_PLAN_URL {
                            Ok(json!({"data": []}).to_string())
                        } else if url == QIANFAN_METADATA_URL {
                            Ok(json!({"data": []}).to_string())
                        } else {
                            Err(format!("unexpected URL: {url}"))
                        }
                    }
                },
            )
            .await;
        let error = match outcome {
            Ok(_) => panic!("an empty plan list must fail the sync"),
            Err(error) => error,
        };
        assert!(
            error.contains(QIANFAN_PLAN_URL),
            "the error must name the plan source: {error}"
        );
    }
    assert_eq!(snapshot(), before, "an empty plan list must not write config");

    calls.lock().expect("call log lock").clear();
    {
        let sink = calls.clone();
        let outcome: Result<TemplateSyncExecution, String> =
            execute_template_sync_at_generation_with_fetch(
                None,
                "qianfan-token-plan-openai",
                0,
                move |url, token| {
                    let sink = sink.clone();
                    async move {
                        sink.lock()
                            .expect("call log lock")
                            .push((url.clone(), token.clone()));
                        if url == QIANFAN_PLAN_URL {
                            Ok("not-json".to_string())
                        } else if url == QIANFAN_METADATA_URL {
                            Ok(json!({"data": []}).to_string())
                        } else {
                            Err(format!("unexpected URL: {url}"))
                        }
                    }
                },
            )
            .await;
        let error = match outcome {
            Ok(_) => panic!("an invalid plan payload must fail the sync"),
            Err(error) => error,
        };
        assert!(
            error.contains(QIANFAN_PLAN_URL),
            "the error must name the plan source: {error}"
        );
    }
    assert_eq!(
        snapshot(),
        before,
        "an invalid plan payload must not write config"
    );
}


