//! Session manager facade: the [`SessionManager`] type, its constructors,
//! and the module surface (issue #3670 split of this file).
//!
//! The behavior lives in purposeful submodules:
//!
//! - [`directories`] — workspace directory access and hydration, path helpers
//! - [`pool`] — workspace-pool lifecycle: pre-allocation, pooled sessions, stats
//! - [`overrides`] — per-session workspace override registration
//! - [`removal`] — session cleanup and the shared-workspace handoff (#3636)
//!
//! `session::mod` glob-re-exports this module, so the `session::*` surface
//! and all importer paths are unchanged.

use log::info;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use super::types::SessionWorkspaceInfo;
use crate::services::SessionDirectoryService;

mod directories;
mod overrides;
mod pool;
mod removal;

#[derive(Clone, Debug)]
pub struct SessionManager {
    pub(crate) directory_service: SessionDirectoryService,
    pub(crate) workspace_pool: Arc<RwLock<HashMap<String, SessionWorkspaceInfo>>>,
}

impl SessionManager {
    pub fn new() -> Result<Self, String> {
        let profile = crate::profile::resolve_profile();
        let base_data_dir = crate::profile::data_dir(profile);
        Self::new_with_base_dir(base_data_dir)
    }

    pub fn new_with_base_dir(base_data_dir: PathBuf) -> Result<Self, String> {
        let directory_service = SessionDirectoryService::new(base_data_dir.clone())?;

        info!("SessionManager initialized with base directory: {base_data_dir:?}");

        Ok(Self {
            directory_service,
            workspace_pool: Arc::new(RwLock::new(HashMap::new())),
        })
    }
}
