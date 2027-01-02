pub use sea_orm_migration::prelude::*;

pub mod helpers; // Shared migration utilities (idempotency helpers, etc.)
pub mod session_version; // sessions.version trigger SQL (#2878), shared with the write-back

mod m20260206_000001_create_all_tables;
mod m20260208_000002_add_llm_fields_to_sessions;
mod m20260211_000003_create_message_index_meta;
mod m20260212_000004_add_indexes;
mod m20260214_000005_add_lineage_fields_to_sessions;
mod m20260214_000006_add_max_fanout_to_sessions;
mod m20260214_000007_create_knowledge_fts;
mod m20260215_000008_add_cascade_delete_to_sessions;
mod m20260217_000009_ensure_data_integrity;
mod m20260218_000010_add_migration_metadata;
mod m20260301_000011_add_bookmark_to_sessions;
mod m20260302_000012_create_scheduled_tasks;
mod m20260303_000013_add_cached_tools_to_mcp_servers;
mod m20260306_000014_add_yolo_mode_to_sessions;
mod m20260307_000015_add_compact_context;
mod m20260309_000016_add_workspace_override_to_sessions;
mod m20260309_000017_add_usage_to_messages;
mod m20260317_000018_add_yolo_mode_to_scheduled_tasks;
mod m20260317_000019_add_workspace_override_to_scheduled_tasks;
mod m20260320_000020_add_viewed_and_message_timestamps_to_sessions;
mod m20260320_000021_add_attention_timestamps_to_sessions;
mod m20260321_000022_add_schedule_timezone_to_scheduled_tasks;
mod m20260322_000023_add_mcp_server_verification_fields;
mod m20260326_000024_create_knowledge_v2;
mod m20260327_000025_add_stores_session_index;
mod m20260405_000026_add_group_fields_to_scheduled_tasks;
mod m20260405_000027_add_org_fields_to_sessions;
mod m20260406_000028_create_gemini_context_caches;
mod m20260506_000029_add_session_list_indexes;
mod m20260510_000030_add_unsafe_mode_to_sessions;
mod m20260524_000031_add_messages_created_at_index;
mod m20260528_000032_refine_compact_context_contract;
mod m20260528_000033_add_prompt_tokens_to_messages;
mod m20260607_000034_add_session_scheduling_to_scheduled_tasks;
mod m20260611_000035_add_assistant_id_to_sessions;
mod m20260612_000036_drop_agent_config_from_sessions;
mod m20260613_000037_add_unsafe_mode_to_scheduled_tasks;
mod m20260614_000038_drop_group_fields_from_scheduled_tasks;
mod m20260621_000039_normalize_execution_mode_columns;
mod m20260704_000040_add_docker_workspace_isolation;
mod m20260716_000041_add_reset_planning_state_to_scheduled_tasks;
mod m20260725_000042_create_pending_queue;
mod m20260918_000043_add_default_target_session_to_playbooks;
mod m20261005_000044_add_missing_persistence_indexes;
mod m20261018_000045_add_knowledge_performance_indexes;
mod m20261018_000046_add_sessions_status_index;
mod m20261030_000047_add_status_reason_to_sessions;
mod m20261104_000048_add_secret_names_to_mcp_servers;
mod m20261105_000049_add_encrypted_secrets_to_mcp_servers;
mod m20261116_000050_create_session_ownership;
mod m20261117_000051_add_run_claim_to_scheduled_tasks;
mod m20261117_000052_add_forked_from_to_sessions;
mod m20261117_000053_add_version_to_sessions;
mod m20261205_000054_strip_scheduled_session_name_prefix;
mod m20261206_000055_deduplicate_playbooks;
mod m20261211_000056_add_last_error_to_sessions;
mod m20261214_000057_add_last_preflight_token_metrics_to_sessions;
mod m20261216_000058_add_tool_config_override_to_sessions;
mod m20261223_000059_create_known_peers;
mod m20261223_000060_add_remote_delegation_to_known_peers;
mod m20261223_000061_add_remote_node_id_to_sessions;
mod m20261227_000062_add_tier_to_pending_queue;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20260206_000001_create_all_tables::Migration),
            Box::new(m20260208_000002_add_llm_fields_to_sessions::Migration),
            Box::new(m20260211_000003_create_message_index_meta::Migration),
            Box::new(m20260212_000004_add_indexes::Migration),
            Box::new(m20260214_000005_add_lineage_fields_to_sessions::Migration),
            Box::new(m20260214_000006_add_max_fanout_to_sessions::Migration),
            Box::new(m20260214_000007_create_knowledge_fts::Migration),
            Box::new(m20260215_000008_add_cascade_delete_to_sessions::Migration),
            Box::new(m20260217_000009_ensure_data_integrity::Migration),
            Box::new(m20260218_000010_add_migration_metadata::Migration),
            Box::new(m20260301_000011_add_bookmark_to_sessions::Migration),
            Box::new(m20260302_000012_create_scheduled_tasks::Migration),
            Box::new(m20260303_000013_add_cached_tools_to_mcp_servers::Migration),
            Box::new(m20260306_000014_add_yolo_mode_to_sessions::Migration),
            Box::new(m20260307_000015_add_compact_context::Migration),
            Box::new(m20260309_000016_add_workspace_override_to_sessions::Migration),
            Box::new(m20260309_000017_add_usage_to_messages::Migration),
            Box::new(m20260317_000018_add_yolo_mode_to_scheduled_tasks::Migration),
            Box::new(m20260317_000019_add_workspace_override_to_scheduled_tasks::Migration),
            Box::new(m20260320_000020_add_viewed_and_message_timestamps_to_sessions::Migration),
            Box::new(m20260320_000021_add_attention_timestamps_to_sessions::Migration),
            Box::new(m20260321_000022_add_schedule_timezone_to_scheduled_tasks::Migration),
            Box::new(m20260322_000023_add_mcp_server_verification_fields::Migration),
            Box::new(m20260326_000024_create_knowledge_v2::Migration),
            Box::new(m20260327_000025_add_stores_session_index::Migration),
            Box::new(m20260405_000026_add_group_fields_to_scheduled_tasks::Migration),
            Box::new(m20260405_000027_add_org_fields_to_sessions::Migration),
            Box::new(m20260406_000028_create_gemini_context_caches::Migration),
            Box::new(m20260506_000029_add_session_list_indexes::Migration),
            Box::new(m20260510_000030_add_unsafe_mode_to_sessions::Migration),
            Box::new(m20260524_000031_add_messages_created_at_index::Migration),
            Box::new(m20260528_000032_refine_compact_context_contract::Migration),
            Box::new(m20260528_000033_add_prompt_tokens_to_messages::Migration),
            Box::new(m20260607_000034_add_session_scheduling_to_scheduled_tasks::Migration),
            Box::new(m20260611_000035_add_assistant_id_to_sessions::Migration),
            Box::new(m20260612_000036_drop_agent_config_from_sessions::Migration),
            Box::new(m20260613_000037_add_unsafe_mode_to_scheduled_tasks::Migration),
            Box::new(m20260614_000038_drop_group_fields_from_scheduled_tasks::Migration),
            Box::new(m20260621_000039_normalize_execution_mode_columns::Migration),
            Box::new(m20260704_000040_add_docker_workspace_isolation::Migration),
            Box::new(m20260716_000041_add_reset_planning_state_to_scheduled_tasks::Migration),
            Box::new(m20260725_000042_create_pending_queue::Migration),
            Box::new(m20260918_000043_add_default_target_session_to_playbooks::Migration),
            Box::new(m20261005_000044_add_missing_persistence_indexes::Migration),
            Box::new(m20261018_000045_add_knowledge_performance_indexes::Migration),
            Box::new(m20261018_000046_add_sessions_status_index::Migration),
            Box::new(m20261030_000047_add_status_reason_to_sessions::Migration),
            Box::new(m20261104_000048_add_secret_names_to_mcp_servers::Migration),
            Box::new(m20261105_000049_add_encrypted_secrets_to_mcp_servers::Migration),
            Box::new(m20261116_000050_create_session_ownership::Migration),
            Box::new(m20261117_000051_add_run_claim_to_scheduled_tasks::Migration),
            Box::new(m20261117_000052_add_forked_from_to_sessions::Migration),
            Box::new(m20261117_000053_add_version_to_sessions::Migration),
            Box::new(m20261205_000054_strip_scheduled_session_name_prefix::Migration),
            Box::new(m20261206_000055_deduplicate_playbooks::Migration),
            Box::new(m20261211_000056_add_last_error_to_sessions::Migration),
            Box::new(m20261214_000057_add_last_preflight_token_metrics_to_sessions::Migration),
            Box::new(m20261216_000058_add_tool_config_override_to_sessions::Migration),
            Box::new(m20261223_000059_create_known_peers::Migration),
            Box::new(m20261223_000060_add_remote_delegation_to_known_peers::Migration),
            Box::new(m20261223_000061_add_remote_node_id_to_sessions::Migration),
            Box::new(m20261227_000062_add_tier_to_pending_queue::Migration),
        ]
    }
}
