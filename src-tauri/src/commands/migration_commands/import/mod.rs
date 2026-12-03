mod db;
mod entities;
mod skills;
mod tables;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_fk;

use sea_orm::DatabaseConnection;
use std::collections::HashMap;
use std::fs;
use tauri::{command, Emitter};

use crate::lifecycle::database_backup::BackupManager;
use crate::state::get_database_connection;

use super::crypto::decrypt_data;
use super::inspect::check_compatibility;
use super::models::{
    AssistantRecord, CompatibilityStatus, McpServerRecord, MigrationImportResult,
    MigrationSectionReport, PlaybookRecord, ScheduledTaskRecord, SettingsRecord,
    MAX_TOTAL_DECOMPRESSED_BYTES,
};
use super::zip_fs::DecompressionBudget;

pub(crate) use entities::{import_assistants_data, import_mcp_data};

pub(crate) fn check_file_size_bounded(file_path: &str) -> Result<(), String> {
    let len = fs::metadata(file_path)
        .map_err(|e| format!("파일을 읽을 수 없습니다: {}", e))?
        .len();
    if len > MAX_TOTAL_DECOMPRESSED_BYTES {
        return Err(format!(
            "마이그레이션 파일의 크기가 {}MB 제한을 초과했습니다.",
            MAX_TOTAL_DECOMPRESSED_BYTES / (1024 * 1024)
        ));
    }
    Ok(())
}

pub(crate) fn read_and_decrypt_zip(
    file_path: &str,
    password: Option<&str>,
) -> Result<Vec<u8>, String> {
    // Reject the file from its metadata before allocating it whole, and reject
    // the decrypted buffer too, so neither stage keeps bytes above the total
    // decompressed cap (#3183).
    check_file_size_bounded(file_path)?;
    let file_bytes = fs::read(file_path).map_err(|e| format!("파일을 읽을 수 없습니다: {}", e))?;
    if file_bytes.len() as u64 > MAX_TOTAL_DECOMPRESSED_BYTES {
        return Err(format!(
            "마이그레이션 파일의 크기가 {}MB 제한을 초과했습니다.",
            MAX_TOTAL_DECOMPRESSED_BYTES / (1024 * 1024)
        ));
    }
    let zip_bytes = match decrypt_data(&file_bytes, password)? {
        Some(decrypted) => decrypted,
        None => file_bytes,
    };
    if zip_bytes.len() as u64 > MAX_TOTAL_DECOMPRESSED_BYTES {
        return Err(format!(
            "복호화 후 데이터 크기가 {}MB 제한을 초과했습니다.",
            MAX_TOTAL_DECOMPRESSED_BYTES / (1024 * 1024)
        ));
    }
    Ok(zip_bytes)
}

fn validate_archive_and_strategy(
    archive: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>,
    conflict_strategy: &str,
    budget: &mut DecompressionBudget,
) -> Result<(), String> {
    let mut format_version = 1;
    if let Ok(mut manifest_entry) = archive.by_name("manifest.json") {
        // Bounded read: a forged manifest cannot force an unbounded allocation (#3183).
        let content = budget.read_entry_to_string("manifest.json", &mut manifest_entry)?;
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&content) {
            format_version = v
                .get("format_version")
                .and_then(|x| x.as_u64())
                .unwrap_or(1) as u32;
        }
    }

    if let CompatibilityStatus::Incompatible { message } = check_compatibility(format_version) {
        return Err(format!("가져오기 중단: {}", message));
    }

    if conflict_strategy != "skip"
        && conflict_strategy != "overwrite"
        && conflict_strategy != "merge"
    {
        return Err("지원되지 않는 충돌 해결 전략입니다.".to_string());
    }

    Ok(())
}

fn read_json_entry<T: serde::de::DeserializeOwned>(
    archive: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>,
    entry_name: &str,
    budget: &mut DecompressionBudget,
) -> Result<Vec<T>, String> {
    let mut data = Vec::new();
    if let Ok(mut entry) = archive.by_name(entry_name) {
        let content = budget.read_entry_to_string(entry_name, &mut entry)?;
        data = serde_json::from_str(&content).map_err(|e| e.to_string())?;
    }
    Ok(data)
}

#[derive(Default)]
struct SectionTotals {
    imported: usize,
    skipped: usize,
    errors: usize,
}

impl SectionTotals {
    fn record(
        &mut self,
        reports: &mut HashMap<String, MigrationSectionReport>,
        key: &str,
        report: MigrationSectionReport,
    ) {
        self.imported += report.success;
        self.skipped += report.skipped;
        self.errors += report.errors.len();
        reports.insert(key.to_string(), report);
    }
}

#[command]
pub async fn import_migration(
    window: tauri::Window,
    file_path: String,
    conflict_strategy: String, // "skip" | "overwrite" | "merge"
    password: Option<String>,
) -> Result<MigrationImportResult, String> {
    // #3039: the import runs on its own connection with foreign-key checks off
    // (see `fk`), so the shared pool keeps enforcing them and no early `?`
    // below can leave a pooled connection with checks disabled.
    let db = get_database_connection();
    super::fk::with_foreign_keys_disabled(db, move |import_db| async move {
        run_import_migration(&window, &import_db, file_path, conflict_strategy, password).await
    })
    .await
}

async fn run_import_migration(
    window: &tauri::Window,
    db: &DatabaseConnection,
    file_path: String,
    conflict_strategy: String, // "skip" | "overwrite" | "merge"
    password: Option<String>,
) -> Result<MigrationImportResult, String> {
    window.emit("migration:progress", 5).ok();

    let zip_bytes = read_and_decrypt_zip(&file_path, password.as_deref())?;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&zip_bytes[..]))
        .map_err(|e| format!("올바른 ZIP 파일이 아닙니다: {}", e))?;
    let mut budget = DecompressionBudget::new();
    validate_archive_and_strategy(&mut archive, &conflict_strategy, &mut budget)?;

    let base_dir = crate::session::get_session_manager()?.get_base_data_dir();
    let backup_manager = BackupManager::new(base_dir.join("libragent.db"));
    let backup_file = backup_manager
        .create_backup(db)
        .await
        .map_err(|e| e.to_string())?;

    window.emit("migration:progress", 20).ok();

    let txn = db::begin_import_transaction(db).await?;
    if conflict_strategy == "overwrite" {
        db::clear_existing_rows_for_overwrite(&txn).await?;
    }

    window.emit("migration:progress", 30).ok();

    let mut reports = HashMap::new();
    let mut totals = SectionTotals::default();

    let settings_data: Vec<SettingsRecord> =
        read_json_entry(&mut archive, "settings.json", &mut budget)?;
    let report = tables::import_settings_data(&txn, settings_data, &conflict_strategy).await?;
    totals.record(&mut reports, "settings", report);
    window.emit("migration:progress", 45).ok();

    let mcp_data: Vec<McpServerRecord> =
        read_json_entry(&mut archive, "mcp_servers.json", &mut budget)?;
    let report = entities::import_mcp_data(&txn, mcp_data, &conflict_strategy).await?;
    totals.record(&mut reports, "mcp_servers", report);
    window.emit("migration:progress", 60).ok();

    let assistants_data: Vec<AssistantRecord> =
        read_json_entry(&mut archive, "assistants.json", &mut budget)?;
    let report =
        entities::import_assistants_data(&txn, assistants_data, &conflict_strategy).await?;
    totals.record(&mut reports, "assistants", report);
    window.emit("migration:progress", 75).ok();

    let playbooks_data: Vec<PlaybookRecord> =
        read_json_entry(&mut archive, "playbooks.json", &mut budget)?;
    let report = tables::import_playbooks_data(&txn, playbooks_data, &conflict_strategy).await?;
    totals.record(&mut reports, "playbooks", report);
    window.emit("migration:progress", 85).ok();

    let tasks_data: Vec<ScheduledTaskRecord> =
        read_json_entry(&mut archive, "scheduled_tasks.json", &mut budget)?;
    let report = tables::import_tasks_data(&txn, tasks_data, &conflict_strategy).await?;
    totals.record(&mut reports, "scheduled_tasks", report);
    window.emit("migration:progress", 90).ok();

    let transaction_ok = db::validate_foreign_keys(&txn).await;

    if transaction_ok && totals.errors == 0 {
        db::commit_import_transaction(txn).await?;
        let report_skills =
            skills::restore_user_skills(window, &zip_bytes, &conflict_strategy, &mut budget)?;
        totals.record(&mut reports, "user_skills", report_skills);
        window.emit("migration:progress", 100).ok();

        Ok(MigrationImportResult {
            sections_imported: reports,
            total_imported: totals.imported,
            total_skipped: totals.skipped,
            total_errors: totals.errors,
        })
    } else {
        db::rollback_and_restore_backup(txn, &backup_manager, &backup_file, totals.errors).await
    }
}
