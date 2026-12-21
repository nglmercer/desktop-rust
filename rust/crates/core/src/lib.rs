//! Repository workflows shared by the CLI and browser/native transports.
pub mod application;
pub mod copilot;
mod copilot_app;
mod copilot_bridge;
mod repository_execute;
pub use copilot_bridge::{copilot_list_models, copilot_quota_snapshots, copilot_runtime_probe};
pub mod executable;
pub mod migration;
pub mod secret_store;
pub mod updater;
pub use application::{
    ApplicationService, BACKEND_VERSION, Capabilities, IBackendError, IRequest, JobState,
};
pub use secret_store::{SecretStore, StoreInfo, StoreKind};
mod accounts;
pub use accounts::{
    AccountAssignment, AccountTarget, RepositoryAccount, ScopedAssociation, StoredAccount,
};
mod repository_context;
pub use repository_context::{
    ForkContributionTarget, RepositoryContext, RepositoryIdentity, RepositoryMetadata,
};
mod repo_rules;
pub use repo_rules::{NameRuleFailure, NameRulesActor, NameRulesPolicy};
mod branch_policy;
mod terminals;
pub use terminals::{
    DesktopCustomTerminal, available_terminals, open_registered_custom_terminal,
    open_registered_terminal,
};
mod assisted_head;
mod assisted_objects;
mod assisted_private;
mod file_manager;
pub(crate) mod host_fs;
mod release_notes;
pub use file_manager::reveal_registered_repository;
pub use release_notes::{ReleaseNotesChannel, release_changelog};
pub mod askpass;
pub mod cancellation;
pub mod comparison_snapshots;
pub mod hook_decision;
pub mod hook_progress;
#[cfg(unix)]
mod hook_proxy;
#[cfg(not(unix))]
mod hook_proxy {
    pub(crate) struct HookProxy;
    impl HookProxy {
        pub(crate) async fn decide(&mut self) -> anyhow::Result<()> {
            anyhow::bail!("interactive hooks are unavailable on this platform")
        }
    }
}
#[cfg(unix)]
mod hook_trace;
mod hooks;
pub mod printenvz;
mod renderer_credential;
mod shell_env;
pub use branch_policy::{BranchPermissions, BranchPolicy, DefaultBranch};
mod commit;
mod commit_checkpoint;
mod commit_ref_guard;
pub use commit_ref_guard::CommitReferenceGuard;
mod diff;
mod editors;
mod index_transaction;
pub use editors::{
    DesktopCustomEditor, EditorLaunch, ExternalEditor, available_editors,
    open_global_git_config_custom_editor, open_global_git_config_editor,
    parse_windows_integration_arguments, resolve_macos_app_path, validate_custom_integration_path,
};
mod discard;
mod discard_fs;
mod fetch_error;
mod git_credentials;
mod github;
mod github_api;
mod github_checkout;
mod github_create;
mod lfs_progress;
pub use git_credentials::helper as git_credential_helper;
mod lfs;
mod lfs_attributes;
mod lfs_operations;
pub use lfs::LfsInstallScope;
pub use lfs_operations::{LfsTransferRequest, lfs_install, lfs_tool_status};
mod paths;
mod remote_discovery;
pub use remote_discovery::{ManagedRemoteAction, safe_fetch_remotes, safe_remote_url};
mod file_version_fence;
mod owned_lock;
mod ref_lock;
mod refs;
mod renderer_cherry_pick;
mod renderer_fast_forward;
mod renderer_fetch;
mod renderer_pull;
mod renderer_pull_submodule_recovery;
pub use renderer_pull::RendererPullRequest;
mod renderer_merge;
mod renderer_push;
mod renderer_rebase;
mod renderer_reset;
mod renderer_revert;
mod renderer_update_ref;
mod renderer_working_file;
pub mod renderer_worktree;
mod resolution_diff;
pub use refs::symbolic_ref;
mod repository_discovery;
#[cfg(test)]
mod test_platform;
pub use repository_discovery::{display_canonical, repository_type, trust_repository};
mod creation;
mod gitignore;
pub use gitignore::GitIgnoreAction;
mod preferences;
mod publish;
mod publish_origin;
pub use publish_origin::publication_config_preflight;
mod protected_resources;
mod publish_receipt;
pub use protected_resources::{ProtectedResources, protected_resources};
mod settings;
mod shared_index_backup;
mod storage;
pub use paths::{
    canonical_mutation_path, clone_destination_status, clone_destination_status_for_url,
    destination_is_clone_of, directory_exists, directory_path, path_exists, user_host_path,
};
mod submodules;
mod worktrees;
pub use preferences::{Preferences, PreferencesPatch, PreferencesStore, Theme};
pub use settings::{
    ConfigScope, GitReadSettingKey, git_global_config_path, git_settings, git_version,
    set_git_setting,
};
pub use worktrees::{worktrees_at, worktrees_from_git_dir};
mod history;
mod index_object_backup;
mod stash;
mod stash_renderer;
pub use stash::remote_deletion::{RemoteBranchDeletion, UpstreamDeletion};
mod state;
pub use state::OperationState;
mod process;
mod push_error;
mod stream_redaction;
pub use copilot_app::open_copilot_app;
pub use executable::{
    git_for_windows_install_path, resolve_executable, windows_copilot_install_metadata,
    windows_shell_registry_metadata,
};
pub use github::{GitHubAction, GitHubRequest, execute_github};
pub use shell_env::renderer_shell_env;
mod protocol;
mod registry;
mod status;
use anyhow::{Context, Result, bail};
pub use creation::CreationFile;
pub use protocol::*;
pub use registry::{
    CloneAccount, CloneOptions, Registry, SavedRepositories, SavedRepositoryRecord,
    clone_repository, clone_repository_selected, clone_repository_with_options, initialize,
    initialize_desktop_repository, recover_selected_clone, recover_selected_clone_with_staging,
};
use serde_json::Value;
use std::{
    ffi::OsString,
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Mutex;
type NativeSessionSlot = Arc<Mutex<Option<copilot::native_turn::NativeSession>>>;
type NativeSessions = Arc<Mutex<std::collections::HashMap<String, NativeSessionSlot>>>;
#[derive(Clone)]
pub struct Repository {
    path: PathBuf,
    retained_clone_staging: Option<PathBuf>,
    gate: Arc<Mutex<()>>,
    saved_scope: Option<SavedRepositoryScope>,
    copilot_runtime_root: Option<PathBuf>,
    native_copilot_sessions: NativeSessions,
    native_copilot_slots: Arc<tokio::sync::Semaphore>,
}

#[derive(Clone)]
struct SavedRepositoryScope {
    registry: Registry,
    record_id: Option<String>,
}

impl Repository {
    /// Resolve the working tree root so all clients agree on relative paths.
    pub async fn open(path: &Path) -> Result<Self> {
        let path = display_canonical(path.canonicalize().context("resolve repository path")?);
        Self::open_pinned(&path).await
    }

    /// Resolve the working tree root with the typed routing environment an
    /// assisted repository operation explicitly carries across the host boundary.
    pub async fn open_with_environment(
        path: &Path,
        environment: &std::collections::BTreeMap<String, Option<String>>,
    ) -> Result<Self> {
        let path = display_canonical(path.canonicalize().context("resolve repository path")?);
        Self::open_pinned_with_environment(&path, environment).await
    }

    /// Run Git discovery from the supplied path without resolving it first.
    /// Selected clone uses this only with a held directory descriptor path.
    pub(crate) async fn open_pinned(path: &Path) -> Result<Self> {
        Self::open_pinned_with_environment(path, &Default::default()).await
    }

    pub(crate) async fn open_pinned_with_environment(
        path: &Path,
        environment: &std::collections::BTreeMap<String, Option<String>>,
    ) -> Result<Self> {
        for key in environment.keys() {
            anyhow::ensure!(
                crate::assisted_head::assisted_push_config_environment_key(key),
                "unsupported repository discovery environment key"
            );
        }
        let output = process::run_bound_discovery_with_environment(
            path,
            &args(&["rev-parse", "--show-toplevel"]),
            environment,
        )
        .await?;
        if output.code != 0 {
            bail!("not a working tree: {}", output.text().stderr.trim());
        }
        let root = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
        Ok(Self {
            path: PathBuf::from(os_from_bytes(root)?),
            retained_clone_staging: None,
            gate: Arc::new(Mutex::new(())),
            saved_scope: None,
            copilot_runtime_root: None,
            native_copilot_sessions: Arc::new(Mutex::new(std::collections::HashMap::new())),
            native_copilot_slots: Arc::new(tokio::sync::Semaphore::new(
                copilot_bridge::MAX_NATIVE_SESSIONS,
            )),
        })
    }

    /// Private clone artifacts retained for explicit inspection, when this
    /// handle was returned by a selected-account clone.
    pub fn retained_clone_staging(&self) -> Option<&Path> {
        self.retained_clone_staging.as_deref()
    }

    /// Associate this handle with a registry without reading or creating files.
    pub fn with_registry(mut self, registry: Registry) -> Self {
        self.saved_scope = Some(SavedRepositoryScope {
            registry,
            record_id: None,
        });
        self
    }

    /// Use the host-selected Copilot package without changing process environment.
    pub fn with_copilot_runtime_root(mut self, root: PathBuf) -> Self {
        self.copilot_runtime_root = Some(root);
        self
    }

    /// Bind a known saved record so forget/re-add cannot select a different account.
    pub fn with_saved_record(mut self, registry: Registry, id: String) -> Self {
        self.saved_scope = Some(SavedRepositoryScope {
            registry,
            record_id: Some(id),
        });
        self
    }

    /// Identify a fixed startup scope without reading account or registry files.
    pub fn fixed_saved_record(&self) -> Option<(String, &str)> {
        self.saved_scope.as_ref().and_then(|scope| {
            scope
                .record_id
                .as_deref()
                .map(|id| (scope.registry.namespace_id(), id))
        })
    }

    pub(crate) fn account_registry(&self) -> Option<&Registry> {
        self.saved_scope.as_ref().map(|scope| &scope.registry)
    }

    pub(crate) fn saved_record(&self) -> Result<Option<registry::SavedRepositoryRecord>> {
        let Some(scope) = &self.saved_scope else {
            return Ok(None);
        };
        if let Some(id) = &scope.record_id {
            let record = scope
                .registry
                .record_by_id(id)?
                .context("Saved repository changed; select it again")?;
            anyhow::ensure!(
                record.path == self.path,
                "Saved repository working tree changed; select it again"
            );
            Ok(Some(record))
        } else {
            scope.registry.record_for_path(&self.path)
        }
    }

    /// Select a native registered worktree, preserving or adopting its saved record.
    pub async fn open_worktree(&self, path: GitPath) -> Result<Self> {
        let registry = self
            .account_registry()
            .context("Select a repository registry before opening a worktree")?
            .clone();
        let requested = directory_path(path)?;
        let requested = if requested.is_absolute() {
            requested
        } else {
            self.path.join(requested)
        };
        let target = Self::open(&requested).await?;
        anyhow::ensure!(
            repository_discovery::canonical_display(&requested)? == target.path,
            "Worktree path must name its working tree root"
        );
        // A stale registered path may now contain a different repository.
        // Common-directory equality validates membership, never account scope.
        anyhow::ensure!(
            self.common_directory().await? == target.common_directory().await?,
            "Working tree belongs to another repository"
        );
        let worktrees = self.worktrees().await?;
        let mut known = false;
        for worktree in worktrees
            .as_array()
            .context("Invalid native working tree list")?
        {
            let path = directory_path(serde_json::from_value(worktree["path"].clone())?)?;
            if repository_discovery::canonical_display(&path).is_ok_and(|path| path == target.path)
            {
                known = worktree["bare"] == false && worktree["prunable"].is_null();
                break;
            }
        }
        anyhow::ensure!(known, "Path is not an available registered working tree");
        let source = self.saved_record()?;
        let root = target.path.clone();
        let saved_registry = registry.clone();
        let record = cancellation::blocking(move || {
            saved_registry.switch_worktree_record(source.as_ref(), root)
        })
        .await?;
        Ok(target.with_saved_record(registry, record.id))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stable native-path identity shared by snapshots and transport selection fences.
    pub fn id(&self) -> String {
        use sha2::{Digest, Sha256};
        format!(
            "{:x}",
            Sha256::digest(self.path.as_os_str().as_encoded_bytes())
        )
    }

    /// Serialize operations across sessions sharing this repository handle.
    pub async fn execute(&self, operation: Operation) -> Result<Value> {
        // A prepared ref transaction waits for renderer verification while Git
        // already holds its ref locks. Holding this handle's gate across that
        // round trip would deadlock the verification reads; Git's locks and the
        // compare-and-swap provide the mutation boundary instead.
        if matches!(operation, Operation::RendererUpdateRefTransaction { .. }) {
            return git_credentials::scope(
                self,
                &operation,
                Box::pin(self.execute_inner(operation.clone())),
            )
            .await;
        }
        let _guard = cancellation::wait(self.gate.lock()).await?;
        cancellation::Cancellation::current().check()?;
        if let Operation::ManageRemote { action } = &operation
            && !action.is_supported()
        {
            return Ok(serde_json::json!({"kind":"unsupported"}));
        }
        if matches!(
            operation,
            Operation::PublishContinuePreview { .. } | Operation::PublishContinue { .. }
        ) {
            publication_config_preflight(&self.path).await?;
        }
        git_credentials::scope(
            self,
            &operation,
            Box::pin(self.execute_inner(operation.clone())),
        )
        .await
    }

    async fn execute_inner(&self, operation: Operation) -> Result<Value> {
        if let Operation::Github { request } = operation {
            return self.execute_github_bound(request).await;
        }
        if matches!(operation, Operation::Snapshot) {
            return Ok(serde_json::to_value(self.snapshot().await?)?);
        }
        if let Operation::StatusDetailed { include_untracked } = operation {
            return Ok(serde_json::to_value(
                self.detailed_status(include_untracked).await?,
            )?);
        }
        if Self::handles_commit_operation(&operation) {
            return self.execute_commit_operation(operation).await;
        }
        if Self::handles_index_operation(&operation) {
            return self.execute_index_operation(operation).await;
        }
        if Self::handles_assisted_config_operation(&operation) {
            return self.execute_assisted_config_operation(operation).await;
        }
        if Self::handles_assisted_objects_operation(&operation) {
            return self.execute_assisted_objects_operation(operation).await;
        }
        if Self::handles_renderer_diff_operation(&operation) {
            return self.execute_renderer_diff_operation(operation).await;
        }
        if Self::handles_checkout_operation(&operation) {
            return self.execute_checkout_operation(operation).await;
        }
        if Self::handles_branch_operation(&operation) {
            return self.execute_branch_operation(operation).await;
        }
        if Self::handles_copilot_operation(&operation) {
            return self.execute_copilot_operation(operation).await;
        }
        let command = self.command(operation).await?;
        Ok(serde_json::to_value(self.run(&command).await?.text())?)
    }

    pub(crate) async fn run(&self, command: &[OsString]) -> Result<process::RawOutput> {
        process::run(&self.path, command).await
    }

    async fn run_with_environment(
        &self,
        command: &[OsString],
        environment: &std::collections::BTreeMap<String, Option<String>>,
    ) -> Result<process::RawOutput> {
        process::run_git_with_environment(&self.path, command, None, None, environment).await
    }

    async fn replay_command(
        &self,
        command: &str,
        commit: &str,
        mainline: Option<u32>,
    ) -> Result<Vec<OsString>> {
        let mut values = args(&[command]);
        if command == "revert" {
            values.push("--no-edit".into());
        }
        if let Some(mainline) = mainline {
            if mainline == 0 {
                bail!("mainline is one-based");
            }
            values.extend(args(&["--mainline", &mainline.to_string()]));
        }
        values.push(self.resolve_commit(commit).await?.into());
        Ok(values)
    }

    async fn validate_branch(&self, name: &str) -> Result<()> {
        if name.starts_with('-') || name.contains("@{") {
            bail!("invalid branch name");
        }
        let output = self
            .run(&args(&["check-ref-format", "--branch", name]))
            .await?;
        if output.code != 0 {
            bail!("invalid branch name");
        }
        Ok(())
    }

    async fn validate_tag(&self, name: &str) -> Result<()> {
        if name.starts_with('-') {
            bail!("invalid tag name");
        }
        let output = self
            .run(&args(&["check-ref-format", &format!("refs/tags/{name}")]))
            .await?;
        if output.code != 0 {
            bail!("invalid tag name");
        }
        Ok(())
    }

    async fn resolve_commit(&self, revision: &str) -> Result<String> {
        let output = self
            .run(&args(&[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{revision}^{{commit}}"),
            ]))
            .await?;
        if output.code != 0 {
            bail!("revision does not resolve to a commit");
        }
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }
}

fn args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

fn validate_remote(remote: &str) -> Result<()> {
    if remote.is_empty()
        || remote.starts_with(['-', '.'])
        || !remote
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        bail!("invalid configured remote name");
    }
    Ok(())
}

fn path_command(prefix: &[&str], paths: Vec<GitPath>) -> Result<Vec<OsString>> {
    if paths.is_empty() {
        bail!("select at least one file");
    }
    let mut command = args(prefix);
    for path in paths {
        command.push(validate_path(path)?);
    }
    Ok(command)
}

fn validate_path(path: GitPath) -> Result<OsString> {
    let value = match path {
        GitPath::Text(text) => OsString::from(text),
        GitPath::Bytes { bytes } => os_from_bytes(&bytes)?,
    };
    let path = Path::new(&value);
    if value.is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        bail!("path must be a literal repository-relative file path");
    }
    // NUL cannot be passed to an operating system command.
    if value.as_encoded_bytes().contains(&0) {
        bail!("path contains NUL");
    }
    Ok(value)
}
fn os_from_bytes(bytes: &[u8]) -> Result<OsString> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(OsString::from_vec(bytes.to_vec()))
    }
    #[cfg(not(unix))]
    {
        Ok(OsString::from(std::str::from_utf8(bytes)?))
    }
}
#[cfg(test)]
mod future_size_tests {
    use super::*;
    #[test]
    fn repository_operation_future_fits_normal_process_stacks() {
        let repository = Repository {
            path: PathBuf::from("."),
            retained_clone_staging: None,
            gate: Arc::new(Mutex::new(())),
            saved_scope: None,
            copilot_runtime_root: None,
            native_copilot_sessions: Arc::new(Mutex::new(std::collections::HashMap::new())),
            native_copilot_slots: Arc::new(tokio::sync::Semaphore::new(
                copilot_bridge::MAX_NATIVE_SESSIONS,
            )),
        };
        let future = repository.execute(Operation::Status);
        let bytes = std::mem::size_of_val(&future);
        assert!(
            bytes <= 256 * 1024,
            "Repository operation future grew to {bytes} bytes; box large workflow boundaries before composing it into CLI/bridge futures"
        );
    }
}
