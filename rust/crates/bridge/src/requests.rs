use desktop_core::Operation;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Auth {
    pub(super) token: String,
}

#[derive(Deserialize)]
pub(super) struct Rpc {
    pub(super) id: u64,
    pub(super) repository_id: Option<String>,
    /// Resolves the repository for this request alone, without the selection.
    #[serde(default)]
    pub(super) repository_path: Option<String>,
    #[serde(flatten)]
    pub(super) operation: ApplicationOperation,
}

#[derive(Deserialize)]
#[serde(untagged)]
// Repository requests are deserialized once per bridge call; boxing the large
// Operation variant would add indirection at every match site for no hot-path
// benefit.
#[allow(clippy::large_enum_variant)]
pub(super) enum ApplicationOperation {
    Control(ControlOperation),
    Management(ManagementOperation),
    Repository(Operation),
}

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum ControlOperation {
    Cancel {
        request_id: u64,
    },
    HookDecision {
        request_id: u64,
        decision_id: String,
        ignore_failure: bool,
    },
    AskpassReply {
        request_id: u64,
        prompt_id: String,
        secret: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum ManagementOperation {
    AvailableEditors,
    AvailableTerminals,
    ValidateCustomIntegration {
        path: String,
    },
    ParseWindowsIntegrationArguments {
        arguments: String,
    },
    ResolveMacosAppPath {
        bundle_id: String,
    },
    GitForWindowsInstallPath,
    WindowsCopilotInstallMetadata,
    ReleaseChangelog {
        #[serde(default)]
        channel: Option<desktop_core::ReleaseNotesChannel>,
        #[serde(default)]
        limit: Option<u16>,
    },
    RevealRepository,
    OpenTerminal {
        name: String,
        directory: String,
    },
    OpenCustomTerminal {
        terminal: desktop_core::DesktopCustomTerminal,
        directory: String,
    },
    OpenGlobalGitConfigEditor {
        editor_name: String,
    },
    OpenCustomGlobalGitConfigEditor {
        editor: desktop_core::DesktopCustomEditor,
    },
    GitVersion,
    GitGlobalConfigPath,
    ResolveExecutable {
        command: String,
        #[serde(default)]
        path: Option<String>,
    },
    OpenCopilotApp {
        executable: String,
        repository_path: String,
    },
    CopilotProbe {
        #[serde(default)]
        runtime_root: Option<String>,
    },
    CopilotListModels {
        account: desktop_core::CopilotAccount,
    },
    CopilotQuotaSnapshots {
        account: desktop_core::CopilotAccount,
    },
    RendererShellEnv {
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        shell_kind: Option<String>,
    },
    OpenEditor {
        path: Option<desktop_core::GitPath>,
        #[serde(default)]
        editor_name: Option<String>,
    },
    OpenCustomEditor {
        path: Option<desktop_core::GitPath>,
        editor: desktop_core::DesktopCustomEditor,
    },
    GetPreferences,
    UpdatePreferences {
        preferences: desktop_core::PreferencesPatch,
    },
    KeychainGet {
        service: String,
        account: String,
    },
    KeychainSet {
        service: String,
        account: String,
        password: String,
    },
    KeychainDelete {
        service: String,
        account: String,
    },
    ListRepositories,
    ListCloneRecoveries {
        #[serde(default)]
        report_recovery_status: bool,
    },
    RecoverClone {
        recovery_id: String,
        #[serde(default)]
        report_retained_staging: bool,
    },
    RepositoryBinding {
        path: desktop_core::GitPath,
    },
    ReleaseComparisonSnapshot {
        snapshot_id: String,
    },
    LfsRepository {
        path: desktop_core::GitPath,
        action: LfsRepositoryAction,
    },
    GitReadRepositorySetting {
        path: desktop_core::GitPath,
        key: desktop_core::GitReadSettingKey,
        #[serde(default)]
        only_local: bool,
        #[serde(default)]
        canonical_bool: bool,
    },
    GitRepositoryEffectiveIdentity {
        path: desktop_core::GitPath,
        role: desktop_core::GitIdentityRole,
        #[serde(default)]
        environment: std::collections::BTreeMap<String, Option<String>>,
    },
    RepositorySafeFetchRemotes {
        path: desktop_core::GitPath,
    },
    RepositoryWorktrees {
        path: desktop_core::GitPath,
    },
    RepositoryWorktreesFromGitDir {
        path: desktop_core::GitPath,
    },
    RepositoryProtectedResources {
        path: desktop_core::GitPath,
    },
    RepositorySafeRemoteUrl {
        path: desktop_core::GitPath,
        name: String,
    },
    RepositorySymbolicRef {
        path: desktop_core::GitPath,
        reference: String,
    },
    ManageRepositoryRemote {
        path: desktop_core::GitPath,
        action: desktop_core::ManagedRemoteAction,
    },
    SetRepositoryDescription {
        path: desktop_core::GitPath,
        description: String,
    },
    WriteRepositoryCreationFile {
        path: desktop_core::GitPath,
        kind: desktop_core::CreationFile,
        contents: String,
    },
    RepositoryGitIgnore {
        path: desktop_core::GitPath,
        action: desktop_core::GitIgnoreAction,
    },
    ReadRepositoryCreationStatus {
        path: desktop_core::GitPath,
        action: CreationStatusAction,
    },
    CreateInitialCommit {
        path: desktop_core::GitPath,
        paths: Vec<desktop_core::GitPath>,
    },
    RepositoryType {
        path: desktop_core::GitPath,
    },
    DirectoryExists {
        path: desktop_core::GitPath,
    },
    PathExists {
        path: desktop_core::GitPath,
    },
    CloneDestinationStatus {
        path: desktop_core::GitPath,
        #[serde(default)]
        url: Option<String>,
    },
    CanonicalMutationPath {
        path: desktop_core::GitPath,
    },
    TrustRepository {
        path: desktop_core::GitPath,
    },
    OpenRepository {
        path: desktop_core::GitPath,
        // The initiator will refresh after the reply, so only other sessions need this event.
        #[serde(default)]
        requester_refreshes: bool,
    },
    SelectRepository {
        path: desktop_core::GitPath,
    },
    ClearRepository,
    OpenWorktree {
        path: desktop_core::GitPath,
    },
    ForgetRepository {
        path: desktop_core::GitPath,
    },
    InitRepository {
        path: desktop_core::GitPath,
    },
    InitializeDesktopRepository {
        path: desktop_core::GitPath,
        default_branch: String,
    },
    CloneRepository {
        url: String,
        path: desktop_core::GitPath,
        #[serde(default)]
        branch: Option<String>,
        #[serde(default)]
        default_branch: Option<String>,
        #[serde(default)]
        recursive: bool,
        #[serde(default)]
        report_progress: bool,
        #[serde(default)]
        report_retained_staging: bool,
        #[serde(default)]
        proxy: Option<desktop_core::RendererProxy>,
        #[serde(default)]
        allow_protocol: Option<String>,
        #[serde(default)]
        config_parameters: Option<String>,
        #[serde(default)]
        account: Option<desktop_core::CloneAccount>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum LfsRepositoryAction {
    Status {},
    FileTracking { paths: Vec<desktop_core::GitPath> },
    InstallHooks { force: bool },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum CreationStatusAction {
    Detailed {
        include_untracked: bool,
    },
    Context {},
    ConflictDetails {
        kind: desktop_core::StatusConflictKind,
    },
}
