//! Spawn wiring for persistent shells: platform command construction,
//! environment application, and the Windows kill-on-close job (#3113).

use super::secrets::SecretMap;
use crate::session_isolation::ShellType;
use anyhow::Result;
use std::path::PathBuf;
use std::process::Stdio;
use tokio::process::Command;
use tracing::debug;

/// Builds the platform shell command with piped stdio, isolated environment,
/// and working directory — everything except spawning.
///
/// # Platform-specific behavior
/// - Unix: Spawns `bash --norc --noprofile` (shell_type must be Bash)
/// - Windows (PowerShell): Spawns `powershell.exe -NoProfile -NoLogo -NonInteractive`
/// - Windows (Cmd): Spawns `cmd.exe /Q /K` (no echo, keep running)
pub(super) fn build_shell_command(
    session_id: &str,
    workspace_path: &PathBuf,
    #[cfg_attr(unix, allow(unused_variables))] shell_type: ShellType,
    secrets: &SecretMap,
) -> Result<Command> {
    #[cfg(unix)]
    let mut cmd = {
        // Verify bash exists using the shared utility
        if !crate::utils::platform::command_exists("bash") {
            return Err(anyhow::anyhow!(
                "Bash shell not found. Please install bash to use persistent shell features."
            ));
        }
        Command::new("bash")
    };

    #[cfg(windows)]
    let mut cmd = match shell_type {
        ShellType::PowerShell => {
            let mut c = Command::new("powershell.exe");
            c.arg("-NoProfile");
            c.arg("-NoLogo");
            c.arg("-NonInteractive"); // Critical: removes prompts and echo
            c.creation_flags(0x08000000); // CREATE_NO_WINDOW
            debug!("Creating persistent PowerShell session for: {}", session_id);
            c
        }
        ShellType::Bash => {
            return Err(anyhow::anyhow!(
                "Bash shell type is not supported on Windows"
            ));
        }
        ShellType::Sh => {
            return Err(anyhow::anyhow!("sh shell type is not supported on Windows"));
        }
    };

    // Apply environment isolation to prevent leaking host secrets
    // We do this BEFORE platform-specific environment adjustments (like Unix PATH fix)
    // to ensure whitelisted variables are isolated but specialized ones are preserved.
    apply_shell_env(&mut cmd, secrets, crate::utils::env::get_isolated_env());

    #[cfg(unix)]
    {
        cmd.arg("--norc");
        cmd.arg("--noprofile");

        // Fix: Add ~/.local/bin to PATH as it's often missing in non-interactive shells
        // This is critical for pip installed binaries
        if let Ok(home) = std::env::var("HOME") {
            let local_bin = PathBuf::from(home).join(".local").join("bin");
            let local_bin_str = local_bin.to_string_lossy();

            let path_os = crate::utils::env::get_effective_path_os();
            if !path_os.is_empty() {
                let path_lossy = path_os.to_string_lossy();
                if !path_lossy.contains(local_bin_str.as_ref()) {
                    // Prepend to prioritize local binaries using standard path manipulation
                    let mut paths = std::env::split_paths(&path_os).collect::<Vec<_>>();
                    paths.insert(0, local_bin.clone());
                    if let Ok(new_path) = std::env::join_paths(paths) {
                        cmd.env("PATH", new_path);
                    }
                }
            } else {
                cmd.env("PATH", &local_bin);
            }
        }

        // A new session with no controlling terminal: sudo cannot open
        // /dev/tty and wait on a prompt that nobody can answer.
        // SAFETY: setsid is async-signal-safe and touches no Rust state.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        debug!("Creating persistent bash shell for session: {}", session_id);
    }

    // Set working directory to workspace
    cmd.current_dir(workspace_path);

    debug!(
        "Setting persistent shell working directory to: {}",
        workspace_path.to_string_lossy()
    );

    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    Ok(cmd)
}

/// Clears the host environment, then sets secrets before the app's own variables,
/// so a secret can never override a variable the app sets.
fn apply_shell_env(cmd: &mut Command, secrets: &SecretMap, app_env: Vec<(String, String)>) {
    cmd.env_clear();
    cmd.envs(secrets);
    cmd.envs(app_env);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn app_variables_win_over_secrets_with_the_same_name() {
        let mut cmd = Command::new("shell");
        let secrets = SecretMap::from([
            ("APP_VAR".to_string(), "from-secret".to_string()),
            ("API_TOKEN".to_string(), "t0ken".to_string()),
        ]);
        apply_shell_env(
            &mut cmd,
            &secrets,
            vec![("APP_VAR".to_string(), "from-app".to_string())],
        );
        let envs: Vec<_> = cmd.as_std().get_envs().collect();
        let value_of = |key: &str| {
            envs.iter()
                .find(|(k, _)| *k == OsStr::new(key))
                .and_then(|(_, v)| *v)
        };
        assert_eq!(value_of("APP_VAR"), Some(OsStr::new("from-app")));
        assert_eq!(value_of("API_TOKEN"), Some(OsStr::new("t0ken")));
    }
}

/// Windows #3113: safety net so persistent-shell children cannot outlive the
/// app. Each spawned shell is assigned to a single app-wide job object created
/// with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`; the OS then kills the shell and
/// every process in its tree when the last job handle closes — which happens
/// automatically when this app process exits, even on a crash. The handle is
/// deliberately never closed while the app runs (closing it would kill every
/// shell at once). Explicit kills still go through
/// `crate::utils::process::force_kill_process_tree`; failures here are
/// warn-only and never block shell creation.
#[cfg(windows)]
pub(super) mod kill_on_close_job {
    use std::sync::OnceLock;
    use tracing::warn;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    struct JobHandle(HANDLE);
    // SAFETY: the handle is a process-wide kernel handle that stays valid for the
    // life of the process, and every use (`AssignProcessToJobObject`, plus the
    // implicit close when the last handle goes away) is a thread-safe Win32 call.
    // `JOB` is a `OnceLock`, so the value is moved into it once and only read
    // afterwards, which is why moving it between threads is sound too.
    unsafe impl Send for JobHandle {}
    // SAFETY: see above; `&JobHandle` is only used for AssignProcessToJobObject.
    unsafe impl Sync for JobHandle {}

    static JOB: OnceLock<Option<JobHandle>> = OnceLock::new();

    fn job() -> Option<&'static JobHandle> {
        JOB.get_or_init(|| unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                warn!(
                    "CreateJobObjectW failed for persistent-shell job: {}",
                    std::io::Error::last_os_error()
                );
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                warn!(
                    "SetInformationJobObject(KILL_ON_JOB_CLOSE) failed: {}",
                    std::io::Error::last_os_error()
                );
                windows_sys::Win32::Foundation::CloseHandle(handle);
                return None;
            }
            Some(JobHandle(handle))
        })
        .as_ref()
    }

    pub(super) fn assign_process(pid: u32) {
        let Some(job) = job() else {
            warn!("Persistent shell PID {pid} is not covered by a kill-on-close job");
            return;
        };
        unsafe {
            // A fresh handle with the access rights assignment requires; the
            // tokio child handle's access rights are not guaranteed.
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                warn!(
                    "OpenProcess failed for persistent shell PID {pid}: {}",
                    std::io::Error::last_os_error()
                );
                return;
            }
            let ok = AssignProcessToJobObject(job.0, process);
            windows_sys::Win32::Foundation::CloseHandle(process);
            if ok == 0 {
                warn!(
                    "AssignProcessToJobObject failed for persistent shell PID {pid}: {}",
                    std::io::Error::last_os_error()
                );
            }
        }
    }
}
