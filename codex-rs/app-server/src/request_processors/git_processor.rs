use super::*;
use clone_source::normalize_clone_source;
use codex_exec_server::CreateDirectoryOptions;
use codex_exec_server::Environment;
use codex_exec_server::ExecBackend;
use codex_exec_server::RemoveOptions;
use codex_utils_path_uri::PathUri;
use futures::FutureExt;
use futures::future::BoxFuture;
use futures::future::Shared;
use runner::GitCommandError;
use runner::bounded_diagnostic;
use runner::run_git_command;
use runner::run_git_command_with_env;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

mod clone_source;
mod runner;

#[cfg(test)]
#[path = "git_processor_tests.rs"]
mod tests;

const GIT_STATUS_CACHE_TTL: Duration = Duration::from_millis(500);
const GIT_STATUS_CACHE_CAPACITY: usize = 128;
const GIT_STATUS_TIMEOUT: Duration = Duration::from_secs(5);
const GIT_CLONE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

fn parse_git_status(stdout: &[u8], origin_url: Option<String>) -> GitWorkingTreeStatus {
    let mut status = GitWorkingTreeStatus {
        branch: None,
        head_sha: None,
        upstream: None,
        ahead: 0,
        behind: 0,
        origin_url: origin_url.filter(|url| !url.is_empty()),
        staged_file_count: 0,
        unstaged_file_count: 0,
        untracked_file_count: 0,
        conflicted_file_count: 0,
    };

    for record in stdout.split(|byte| *byte == b'\0') {
        let record = String::from_utf8_lossy(record);
        if let Some(value) = record.strip_prefix("# branch.oid ") {
            if value != "(initial)" {
                status.head_sha = Some(value.to_string());
            }
        } else if let Some(value) = record.strip_prefix("# branch.head ") {
            if value != "(detached)" {
                status.branch = Some(value.to_string());
            }
        } else if let Some(value) = record.strip_prefix("# branch.upstream ") {
            status.upstream = Some(value.to_string());
        } else if let Some(value) = record.strip_prefix("# branch.ab ") {
            let mut counts = value.split_ascii_whitespace();
            status.ahead = parse_tracking_count(counts.next(), '+');
            status.behind = parse_tracking_count(counts.next(), '-');
        } else if record.starts_with("1 ") || record.starts_with("2 ") {
            if let Some(state) = record.split_ascii_whitespace().nth(1) {
                let mut chars = state.chars();
                if chars.next().is_some_and(|state| state != '.') {
                    status.staged_file_count = status.staged_file_count.saturating_add(1);
                }
                if chars.next().is_some_and(|state| state != '.') {
                    status.unstaged_file_count = status.unstaged_file_count.saturating_add(1);
                }
            }
        } else if record.starts_with("? ") {
            status.untracked_file_count = status.untracked_file_count.saturating_add(1);
            status.unstaged_file_count = status.unstaged_file_count.saturating_add(1);
        } else if record.starts_with("u ") {
            status.conflicted_file_count = status.conflicted_file_count.saturating_add(1);
            status.unstaged_file_count = status.unstaged_file_count.saturating_add(1);
        }
    }

    status
}

fn parse_tracking_count(value: Option<&str>, prefix: char) -> u32 {
    value
        .and_then(|value| value.strip_prefix(prefix))
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

#[derive(Clone)]
pub(crate) struct GitRequestProcessor {
    environment_manager: Arc<EnvironmentManager>,
    status_cache: Arc<Mutex<GitStatusCache>>,
}

impl GitRequestProcessor {
    pub(crate) fn new(environment_manager: Arc<EnvironmentManager>) -> Self {
        Self {
            environment_manager,
            status_cache: Arc::new(Mutex::new(GitStatusCache::default())),
        }
    }

    pub(crate) async fn git_diff_to_remote(
        &self,
        params: GitDiffToRemoteParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        self.git_diff_to_origin(params.cwd)
            .await
            .map(|response| Some(response.into()))
    }

    pub(crate) async fn git_status(
        &self,
        params: GitStatusParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let (environment_id, environment) = self.environment(params.environment_id.as_deref())?;
        let cwd = params.cwd.to_inferred_path_uri().ok_or_else(|| {
            invalid_request("git/status requires an absolute environment-native cwd")
        })?;
        let cache_key = GitStatusCacheKey {
            environment_id: environment_id.clone(),
            cwd: cwd.clone(),
        };
        let status = self
            .cached_status(cache_key, environment.get_exec_backend(), cwd)
            .await
            .map_err(|err| internal_error(err.message))?;
        Ok(Some(
            GitStatusResponse {
                environment_id,
                status,
            }
            .into(),
        ))
    }

    pub(crate) async fn git_clone(
        &self,
        params: GitCloneParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let source = normalize_clone_source(&params.source).map_err(invalid_request)?;
        let (environment_id, environment) = self.environment(params.environment_id.as_deref())?;
        let destination_parent = params
            .destination_parent
            .to_inferred_path_uri()
            .ok_or_else(|| {
                invalid_request(
                    "git/clone requires an absolute environment-native destinationParent",
                )
            })?;
        let file_system = environment.get_filesystem();
        let parent_metadata = file_system
            .get_metadata(&destination_parent, /*sandbox*/ None)
            .await
            .map_err(|err| {
                invalid_request(format!("cannot access clone destination parent: {err}"))
            })?;
        if !parent_metadata.is_directory {
            return Err(invalid_request(
                "git/clone destinationParent must be a directory",
            ));
        }
        let destination = destination_parent
            .join(&source.directory_name)
            .map_err(|err| invalid_request(format!("invalid clone destination: {err}")))?;
        match file_system
            .create_directory(
                &destination,
                CreateDirectoryOptions { recursive: false },
                /*sandbox*/ None,
            )
            .await
        {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(invalid_request(format!(
                    "clone destination already exists: {}",
                    destination.inferred_native_path_string()
                )));
            }
            Err(err) => {
                return Err(internal_error(format!(
                    "failed to reserve clone destination: {err}"
                )));
            }
        }

        let output = run_git_command_with_env(
            environment.get_exec_backend(),
            destination_parent,
            vec![
                "clone".to_string(),
                "--".to_string(),
                source.url,
                destination.inferred_native_path_string(),
            ],
            HashMap::from([
                ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
                ("GCM_INTERACTIVE".to_string(), "Never".to_string()),
                ("LANG".to_string(), "C".to_string()),
                ("LC_ALL".to_string(), "C".to_string()),
            ]),
            GIT_CLONE_TIMEOUT,
        )
        .await;
        match output {
            Ok(output) if output.exit_code == 0 => {}
            Ok(output) => {
                remove_partial_clone(Arc::clone(&file_system), &destination).await;
                return Err(internal_error(format!(
                    "git clone failed with exit code {}: {}",
                    output.exit_code,
                    bounded_diagnostic(&output.stderr)
                )));
            }
            Err(err) => {
                remove_partial_clone(Arc::clone(&file_system), &destination).await;
                return Err(internal_error(err.message));
            }
        }

        let status = query_git_status(environment.get_exec_backend(), destination.clone())
            .await
            .map_err(|err| internal_error(err.message))?
            .ok_or_else(|| internal_error("cloned destination is not a Git repository"))?;
        self.status_cache.lock().await.insert(
            GitStatusCacheKey {
                environment_id: environment_id.clone(),
                cwd: destination.clone(),
            },
            Some(status.clone()),
        );
        Ok(Some(
            GitCloneResponse {
                environment_id,
                project_path: destination.into(),
                status,
            }
            .into(),
        ))
    }

    fn environment(
        &self,
        environment_id: Option<&str>,
    ) -> Result<(String, Arc<Environment>), JSONRPCErrorError> {
        match environment_id {
            Some(environment_id) => self
                .environment_manager
                .get_environment(environment_id)
                .map(|environment| (environment_id.to_string(), environment))
                .ok_or_else(|| {
                    invalid_request(format!("environment `{environment_id}` is not configured"))
                }),
            None => self
                .environment_manager
                .try_local_environment()
                .map(|environment| (LOCAL_ENVIRONMENT_ID.to_string(), environment))
                .ok_or_else(|| internal_error("local environment is not configured")),
        }
    }

    async fn cached_status(
        &self,
        cache_key: GitStatusCacheKey,
        backend: Arc<dyn ExecBackend>,
        cwd: PathUri,
    ) -> Result<Option<GitWorkingTreeStatus>, GitCommandError> {
        let future = {
            let mut cache = self.status_cache.lock().await;
            if let Some(cached) = cache.completed.get(&cache_key)
                && cached.created_at.elapsed() <= GIT_STATUS_CACHE_TTL
            {
                return Ok(cached.status.clone());
            }
            if let Some(in_flight) = cache.in_flight.get(&cache_key) {
                in_flight.clone()
            } else {
                let future = query_git_status(backend, cwd).boxed().shared();
                cache.in_flight.insert(cache_key.clone(), future.clone());
                future
            }
        };

        let result = future.await;
        let mut cache = self.status_cache.lock().await;
        cache.in_flight.remove(&cache_key);
        if let Ok(status) = &result {
            cache.insert(cache_key, status.clone());
        }
        result
    }

    async fn git_diff_to_origin(
        &self,
        cwd: PathBuf,
    ) -> Result<GitDiffToRemoteResponse, JSONRPCErrorError> {
        git_diff_to_remote(&cwd)
            .await
            .map(|value| GitDiffToRemoteResponse {
                sha: value.sha,
                diff: value.diff,
            })
            .ok_or_else(|| {
                invalid_request(format!(
                    "failed to compute git diff to remote for cwd: {cwd:?}"
                ))
            })
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct GitStatusCacheKey {
    environment_id: String,
    cwd: PathUri,
}

#[derive(Clone)]
struct CachedGitStatus {
    created_at: Instant,
    status: Option<GitWorkingTreeStatus>,
}

type GitStatusFuture =
    Shared<BoxFuture<'static, Result<Option<GitWorkingTreeStatus>, GitCommandError>>>;

#[derive(Default)]
struct GitStatusCache {
    completed: HashMap<GitStatusCacheKey, CachedGitStatus>,
    insertion_order: VecDeque<GitStatusCacheKey>,
    in_flight: HashMap<GitStatusCacheKey, GitStatusFuture>,
}

impl GitStatusCache {
    fn insert(&mut self, key: GitStatusCacheKey, status: Option<GitWorkingTreeStatus>) {
        self.completed.insert(
            key.clone(),
            CachedGitStatus {
                created_at: Instant::now(),
                status,
            },
        );
        self.insertion_order.retain(|existing| existing != &key);
        self.insertion_order.push_back(key);
        while self.insertion_order.len() > GIT_STATUS_CACHE_CAPACITY {
            if let Some(evicted) = self.insertion_order.pop_front() {
                self.completed.remove(&evicted);
            }
        }
    }
}

async fn query_git_status(
    backend: Arc<dyn ExecBackend>,
    cwd: PathUri,
) -> Result<Option<GitWorkingTreeStatus>, GitCommandError> {
    let status = run_git_command(
        Arc::clone(&backend),
        cwd.clone(),
        vec![
            "status".to_string(),
            "--porcelain=v2".to_string(),
            "--branch".to_string(),
            "-z".to_string(),
        ],
        GIT_STATUS_TIMEOUT,
    );
    let origin = run_git_command(
        backend,
        cwd,
        vec![
            "remote".to_string(),
            "get-url".to_string(),
            "origin".to_string(),
        ],
        GIT_STATUS_TIMEOUT,
    );
    let (status, origin) = tokio::join!(status, origin);
    let status = status?;
    if status.exit_code != 0 {
        let stderr = String::from_utf8_lossy(&status.stderr);
        if stderr.contains("not a git repository") {
            return Ok(None);
        }
        return Err(GitCommandError::new(format!(
            "git status failed with exit code {}: {}",
            status.exit_code,
            bounded_diagnostic(&status.stderr)
        )));
    }
    let origin_url = origin.ok().and_then(|origin| {
        (origin.exit_code == 0).then(|| {
            String::from_utf8_lossy(&origin.stdout)
                .trim_matches(['\0', '\r', '\n'])
                .to_string()
        })
    });
    Ok(Some(parse_git_status(&status.stdout, origin_url)))
}

async fn remove_partial_clone(
    file_system: Arc<dyn codex_exec_server::ExecutorFileSystem>,
    destination: &PathUri,
) {
    if let Err(err) = file_system
        .remove(
            destination,
            RemoveOptions {
                recursive: true,
                force: true,
            },
            /*sandbox*/ None,
        )
        .await
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(
            destination = %destination,
            error = %err,
            "failed to remove partial Git clone"
        );
    }
}
