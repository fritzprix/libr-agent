//! Diagnostics family bodies: the per-session last-error and preflight token
//! metrics stores (#3399, #3526).
//!
//! Inherent methods on `InMemorySessionRepository`; the single
//! `SessionRepository` trait impl in `super::trait_impl` delegates here.

use super::super::error::DbError;
use super::InMemorySessionRepository;
use crate::agent::events::PreflightTokenMetrics;
use crate::agent::llm::types::SessionLastError;

impl InMemorySessionRepository {
    /// Store the summary of the error that ended the last turn (#3399)
    pub(super) async fn set_last_error(
        &self,
        session_id: &str,
        value: Option<&SessionLastError>,
    ) -> Result<(), DbError> {
        let mut last_errors = self.last_errors.write().await;
        match value {
            Some(summary) => {
                let stored = serde_json::to_string(summary)
                    .map_err(|e| DbError::SerializationError(e.to_string()))?;
                last_errors.insert(session_id.to_string(), stored);
            }
            None => {
                last_errors.remove(session_id);
            }
        }
        Ok(())
    }

    /// Read the stored error summary; `None` when absent or not valid JSON
    pub(super) async fn get_last_error(
        &self,
        session_id: &str,
    ) -> Result<Option<SessionLastError>, DbError> {
        let last_errors = self.last_errors.read().await;
        Ok(last_errors
            .get(session_id)
            .and_then(|text| serde_json::from_str::<SessionLastError>(text).ok()))
    }

    /// Store the newest preflight token metrics for the session (#3526)
    pub(super) async fn set_last_preflight_token_metrics(
        &self,
        session_id: &str,
        value: Option<&PreflightTokenMetrics>,
    ) -> Result<(), DbError> {
        let mut metrics = self.last_preflight_token_metrics.write().await;
        match value {
            Some(entry) => {
                let stored = serde_json::to_string(entry)
                    .map_err(|e| DbError::SerializationError(e.to_string()))?;
                metrics.insert(session_id.to_string(), stored);
            }
            None => {
                metrics.remove(session_id);
            }
        }
        Ok(())
    }

    /// Read the stored preflight token metrics; `None` when absent or not
    /// valid JSON
    pub(super) async fn get_last_preflight_token_metrics(
        &self,
        session_id: &str,
    ) -> Result<Option<PreflightTokenMetrics>, DbError> {
        let metrics = self.last_preflight_token_metrics.read().await;
        Ok(metrics
            .get(session_id)
            .and_then(|text| serde_json::from_str::<PreflightTokenMetrics>(text).ok()))
    }
}
