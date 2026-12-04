use crate::agent::poll_tracker::PollTracker;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use tokio::sync::{broadcast, Mutex, Notify, RwLock};
use tokio_util::sync::CancellationToken;

/// Process status enumeration
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ProcessStatus {
    Starting, // Spawning in progress
    Running,  // Actively running
    Finished, // Completed successfully
    Failed,   // Exited with error
    Killed,   // Terminated by user/system
}

/// Process metadata entry
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessEntry {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub session_id: String,
    pub command: String,
    pub status: ProcessStatus,
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub stdout_path: String,
    pub stderr_path: String,
    pub stdout_size: u64,
    pub stderr_size: u64,

    // Poll tracking fields for detecting excessive polling
    #[serde(default)]
    pub last_poll_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub poll_count: u32,
    #[serde(default)]
    pub poll_tracker: PollTracker,
    #[serde(default)]
    pub first_running_poll_at: Option<DateTime<Utc>>,
}

/// Stream type for identifying stdout or stderr
#[derive(Debug, Clone, Copy)]
pub enum StreamType {
    Stdout,
    Stderr,
}

/// Real-time streaming handle for background processes
/// Provides broadcast channels and circular buffers for efficient output access
#[derive(Debug)]
pub struct StreamingHandle {
    /// Broadcast channel for real-time stdout
    pub stdout_tx: broadcast::Sender<String>,

    /// Broadcast channel for real-time stderr
    pub stderr_tx: broadcast::Sender<String>,

    /// In-memory circular buffer (last N lines) for fast polling
    pub stdout_buffer: Arc<Mutex<VecDeque<String>>>,
    pub stderr_buffer: Arc<Mutex<VecDeque<String>>>,

    /// Buffer size limit (default: 1000 lines)
    pub buffer_limit: usize,
}

impl StreamingHandle {
    /// Create new streaming handle with specified buffer limit
    pub fn new(buffer_limit: usize) -> Self {
        let (stdout_tx, _) = broadcast::channel(1000);
        let (stderr_tx, _) = broadcast::channel(1000);

        Self {
            stdout_tx,
            stderr_tx,
            stdout_buffer: Arc::new(Mutex::new(VecDeque::with_capacity(buffer_limit))),
            stderr_buffer: Arc::new(Mutex::new(VecDeque::with_capacity(buffer_limit))),
            buffer_limit,
        }
    }

    /// Add line to stdout buffer (circular, drops oldest if full)
    pub async fn push_stdout(&self, line: String) {
        let mut buffer = self.stdout_buffer.lock().await;
        if buffer.len() >= self.buffer_limit {
            buffer.pop_front();
        }
        buffer.push_back(line.clone());
        drop(buffer);

        let _ = self.stdout_tx.send(line);
    }

    /// Add line to stderr buffer (circular, drops oldest if full)
    pub async fn push_stderr(&self, line: String) {
        let mut buffer = self.stderr_buffer.lock().await;
        if buffer.len() >= self.buffer_limit {
            buffer.pop_front();
        }
        buffer.push_back(line.clone());
        drop(buffer);

        let _ = self.stderr_tx.send(line);
    }

    /// Get last N lines from buffer
    pub async fn get_tail(&self, stream: StreamType, n: usize) -> Vec<String> {
        let buffer = match stream {
            StreamType::Stdout => self.stdout_buffer.lock().await,
            StreamType::Stderr => self.stderr_buffer.lock().await,
        };

        buffer.iter().rev().take(n).rev().cloned().collect()
    }

    /// Get first N lines from buffer
    pub async fn get_head(&self, stream: StreamType, n: usize) -> Vec<String> {
        let buffer = match stream {
            StreamType::Stdout => self.stdout_buffer.lock().await,
            StreamType::Stderr => self.stderr_buffer.lock().await,
        };

        buffer.iter().take(n).cloned().collect()
    }
}

/// Thread-safe process registry with cancellation tokens and streaming handles
#[derive(Debug)]
pub struct ProcessRegistryData {
    pub entries: HashMap<String, ProcessEntry>,
    pub cancellation_tokens: HashMap<String, CancellationToken>,
    pub streaming_handles: HashMap<String, Arc<StreamingHandle>>,
    /// Push-notification bus: fires when a process reaches a terminal state.
    /// Allows `waitForProcess` to block efficiently instead of busy-polling every 100ms.
    pub completion_notifiers: HashMap<String, Arc<Notify>>,
}

pub type ProcessRegistry = Arc<RwLock<ProcessRegistryData>>;

/// Create a new process registry
pub fn create_process_registry() -> ProcessRegistry {
    Arc::new(RwLock::new(ProcessRegistryData {
        entries: HashMap::new(),
        cancellation_tokens: HashMap::new(),
        streaming_handles: HashMap::new(),
        completion_notifiers: HashMap::new(),
    }))
}

pub fn is_active_process_status(status: &ProcessStatus) -> bool {
    matches!(status, ProcessStatus::Starting | ProcessStatus::Running)
}

pub fn is_terminal_process_status(status: &ProcessStatus) -> bool {
    matches!(
        status,
        ProcessStatus::Finished | ProcessStatus::Failed | ProcessStatus::Killed
    )
}

pub fn process_status_label(status: &ProcessStatus) -> String {
    match status {
        ProcessStatus::Starting => "starting".to_string(),
        ProcessStatus::Running => "running".to_string(),
        ProcessStatus::Finished => "finished".to_string(),
        ProcessStatus::Failed => "failed".to_string(),
        ProcessStatus::Killed => "killed".to_string(),
    }
}
