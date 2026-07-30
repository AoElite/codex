use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::LegacyAppPathString;
use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use ts_rs::TS;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct GitStatusParams {
    /// Execution environment containing the repository. Omission preserves local behavior.
    #[ts(optional = nullable)]
    pub environment_id: Option<String>,
    /// Environment-native absolute working directory.
    #[schemars(with = "AbsolutePathBuf")]
    #[ts(as = "AbsolutePathBuf")]
    pub cwd: LegacyAppPathString,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct GitWorkingTreeStatus {
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub origin_url: Option<String>,
    pub staged_file_count: u32,
    pub unstaged_file_count: u32,
    pub untracked_file_count: u32,
    pub conflicted_file_count: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct GitStatusResponse {
    pub environment_id: String,
    pub status: Option<GitWorkingTreeStatus>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct GitCloneParams {
    /// Execution environment where the repository should be cloned.
    #[ts(optional = nullable)]
    pub environment_id: Option<String>,
    /// HTTPS/SSH Git URL or GitHub owner/repository shorthand.
    pub source: String,
    /// Environment-native absolute parent directory for the new checkout.
    #[schemars(with = "AbsolutePathBuf")]
    #[ts(as = "AbsolutePathBuf")]
    pub destination_parent: LegacyAppPathString,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct GitCloneResponse {
    pub environment_id: String,
    #[schemars(with = "AbsolutePathBuf")]
    #[ts(as = "AbsolutePathBuf")]
    pub project_path: LegacyAppPathString,
    pub status: GitWorkingTreeStatus,
}
