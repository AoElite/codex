use codex_exec_server::ExecBackend;
use codex_exec_server::ExecEnvPolicy;
use codex_exec_server::ExecOutputStream;
use codex_exec_server::ExecParams;
use codex_exec_server::ProcessId;
use codex_protocol::config_types::ShellEnvironmentPolicyInherit;
use codex_utils_path_uri::PathUri;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use tokio::time::timeout_at;
use uuid::Uuid;

const GIT_OUTPUT_CAP: usize = 1024 * 1024;

#[derive(Clone, Debug)]
pub(super) struct GitCommandError {
    pub(super) message: String,
}

impl GitCommandError {
    pub(super) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

pub(super) struct GitCommandOutput {
    pub(super) exit_code: i32,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
}

pub(super) async fn run_git_command(
    backend: Arc<dyn ExecBackend>,
    cwd: PathUri,
    args: Vec<String>,
    duration: Duration,
) -> Result<GitCommandOutput, GitCommandError> {
    run_git_command_with_env(
        backend,
        cwd,
        args,
        HashMap::from([
            ("LANG".to_string(), "C".to_string()),
            ("LC_ALL".to_string(), "C".to_string()),
        ]),
        duration,
    )
    .await
}

pub(super) async fn run_git_command_with_env(
    backend: Arc<dyn ExecBackend>,
    cwd: PathUri,
    args: Vec<String>,
    env: HashMap<String, String>,
    duration: Duration,
) -> Result<GitCommandOutput, GitCommandError> {
    let mut argv = Vec::with_capacity(args.len() + 1);
    argv.push("git".to_string());
    argv.extend(args);
    let deadline = Instant::now() + duration;
    let started = timeout_at(
        deadline,
        backend.start(ExecParams {
            process_id: ProcessId::new(format!("git-{}", Uuid::now_v7())),
            argv,
            cwd,
            env_policy: Some(ExecEnvPolicy {
                inherit: ShellEnvironmentPolicyInherit::All,
                ignore_default_excludes: false,
                exclude: Vec::new(),
                r#set: HashMap::new(),
                include_only: Vec::new(),
            }),
            env,
            tty: false,
            pipe_stdin: false,
            arg0: None,
            sandbox: None,
            enforce_managed_network: false,
            managed_network: None,
            network_proxy: None,
        }),
    )
    .await
    .map_err(|_| {
        GitCommandError::new(format!(
            "git command timed out after {} seconds",
            duration.as_secs()
        ))
    })?
    .map_err(|err| GitCommandError::new(format!("failed to start git: {err}")))?;
    let process = started.process;
    match timeout_at(deadline, collect_git_output(Arc::clone(&process))).await {
        Ok(result) => result,
        Err(_) => {
            let _ = process.terminate().await;
            Err(GitCommandError::new(format!(
                "git command timed out after {} seconds",
                duration.as_secs()
            )))
        }
    }
}

async fn collect_git_output(
    process: Arc<dyn codex_exec_server::ExecProcess>,
) -> Result<GitCommandOutput, GitCommandError> {
    let mut after_seq = None;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    loop {
        let remaining = GIT_OUTPUT_CAP.saturating_sub(stdout.len() + stderr.len());
        if remaining == 0 {
            let _ = process.terminate().await;
            return Err(GitCommandError::new(format!(
                "git command output exceeded {GIT_OUTPUT_CAP} bytes"
            )));
        }
        let response = process
            .read(after_seq, Some(remaining), Some(1000))
            .await
            .map_err(|err| GitCommandError::new(format!("failed to read git output: {err}")))?;
        for chunk in response.chunks {
            match chunk.stream {
                ExecOutputStream::Stdout | ExecOutputStream::Pty => {
                    stdout.extend_from_slice(&chunk.chunk.0);
                }
                ExecOutputStream::Stderr => stderr.extend_from_slice(&chunk.chunk.0),
            }
        }
        if let Some(failure) = response.failure {
            return Err(GitCommandError::new(format!(
                "git command failed: {failure}"
            )));
        }
        if response.closed {
            return Ok(GitCommandOutput {
                exit_code: response.exit_code.unwrap_or(-1),
                stdout,
                stderr,
            });
        }
        after_seq = response.next_seq.checked_sub(1).or(after_seq);
    }
}

pub(super) fn bounded_diagnostic(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim()
        .chars()
        .take(4096)
        .collect()
}
