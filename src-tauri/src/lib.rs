mod ai_env;
mod ai_news;
mod ai_sessions;
mod ai_workflow_profiles;
mod ai_gateway;
mod api_contract;
mod app_store;
mod atomic_file;
mod backup;
pub mod ble_lock;
mod claude_profiles;
mod cli_probe;
mod cli_updates;
pub mod cloud_agent;
mod config;
mod crypto;
pub mod dns_inspector;
mod file_sharing;
mod git;
pub mod http_client;
mod job_key;
mod managed_assets;
mod mcp_export;
mod mcp_servers;
mod mcp_templates;
mod messages;
mod protocol_router;
mod proxy;
pub mod realtime_client;
pub mod remote_bot;
mod runtime_profiles;
mod secrets;
mod server_monitor;
pub mod sftp;
mod short_link;
mod skills;
pub mod ssl_certificate;
pub mod uptime_monitor;
pub mod url_tracer;
pub mod webhook_catcher;
mod ssh_tunnels;
mod storage;
mod subagents;
mod tool;
pub mod tunnel;
mod updater;
mod version_detect;
mod workspaces;

mod app_runtime;

#[cfg(test)]
pub(crate) use app_runtime::lock_test_home_env;
pub use app_runtime::run;
#[cfg(test)] pub(crate) use app_runtime::set_git_command_override;
pub(crate) use app_runtime::{
    get_data_dir, get_git_command,
    get_hostname, get_ssh_hosts,
    open_path_with_system,
};
pub(crate) use atomic_file::write_bytes_atomic as atomic_write_bytes;
pub(crate) use atomic_file::write_string_atomic as atomic_write_string;
// Usage statistics, request logs and retention commands. Each one is also
// registered in `app_runtime::run_app`'s `generate_handler!`.
pub use ai_gateway::{
    ai_gateway_create_provider_from_template, ai_gateway_delete_provider_model,
    ai_gateway_delete_provider_template, ai_gateway_provider_templates,
    ai_gateway_request_logs,
    ai_gateway_restore_provider_model,
    ai_gateway_sync_provider_template, ai_gateway_upsert_provider_template,
    ai_gateway_usage_retention_get, ai_gateway_usage_retention_save, ai_gateway_usage_stats,
};
pub use ai_workflow_profiles::{
    ai_workflow_activate_profile, ai_workflow_create_profile, ai_workflow_delete_profile,
    ai_workflow_get_model_sources, ai_workflow_get_profile_matrix, ai_workflow_list_profiles,
    ai_workflow_rename_profile, ai_workflow_save_profile,
};
pub use ssl_certificate::{
    ssl_certificate_create_order, ssl_certificate_delete, ssl_certificate_doh_precheck,
    ssl_certificate_export, ssl_certificate_list, ssl_certificate_verify_and_finalize,
    ssl_check_certificate, ssl_get_config, ssl_save_config, ssl_watchlist_add,
    ssl_watchlist_check_all, ssl_watchlist_list, ssl_watchlist_remove,
};
pub use dns_inspector::{
    dns_inspector_ip_lookup, dns_inspector_query, dns_inspector_tcp_ping,
    dns_inspector_tcp_ping_stream_start, dns_inspector_tcp_ping_stream_stop,
};
pub use url_tracer::commands::url_trace_redirects;
pub use realtime_client::commands::{
    realtime_tunnel_start, realtime_tunnel_status, realtime_tunnel_stop,
};
pub use uptime_monitor::{
    uptime_clear_history, uptime_delete_monitor, uptime_list_monitors, uptime_save_monitor,
    uptime_test_probe, uptime_toggle_monitor,
};
pub use webhook_catcher::{
    webhook_clear_requests, webhook_delete_endpoint, webhook_execute_replay,
    webhook_get_server_status, webhook_list_endpoints, webhook_list_requests,
    webhook_save_endpoint, webhook_start_server,
};

// Test-only discovery hook for the delegated `ble_lock` contract tests. The
// product `ble_lock` module is added by the backend implementation step; this
// include exists only so `cargo test ... ble_lock --lib` compiles and discovers
// the RED behavior tests before that module exists. It declares no product
// symbol and is absent from non-test builds.
#[cfg(test)]
#[path = "ble_lock/tests.rs"]
mod ble_lock_contract_tests;

#[cfg(test)]
mod atomic_file_behavior_tests;

#[cfg(test)]
mod job_key_behavior_tests;

#[cfg(test)]
mod api_contract_behavior_tests;

#[cfg(test)]
mod tool_behavior_tests;


