//! Loopback HTTP/WebSocket transport for the browser and native shells.
#[cfg(feature = "embedded-ui")]
mod frontend;
use axum::{
    Router,
    extract::{
        Request, State, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use desktop_core::{
    Operation, Registry, Repository,
    application::{ApplicationService, BACKEND_VERSION},
    cancellation::{self, Cancellation},
};
use serde::Deserialize;
use serde_json::json;
use std::{collections::VecDeque, future::Future, pin::Pin, sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    sync::{Mutex, Semaphore, mpsc, watch},
    task::JoinSet,
};

struct Bridge {
    repo: Mutex<Option<Repository>>,
    registry: Registry,
    token: String,
    authority: String,
    changes: watch::Sender<serde_json::Value>,
    preferences: watch::Sender<desktop_core::Preferences>,
    shutdown: watch::Receiver<bool>,
    sessions: Arc<Semaphore>,
}

/// Owns a loopback server. Dropping the handle requests shutdown, including open sockets.
/// The session URL is a credential; do not log it in native hosts or diagnostics.
pub struct ServerHandle {
    session_url: String,
    shutdown: watch::Sender<bool>,
    task: Option<tokio::task::JoinHandle<std::io::Result<()>>>,
}

impl ServerHandle {
    pub fn session_url(&self) -> &str {
        &self.session_url
    }

    pub fn is_finished(&self) -> bool {
        self.task.as_ref().is_none_or(|task| task.is_finished())
    }

    /// Wait for a server failure or shutdown. Safe to cancel while waiting.
    pub async fn stopped(&mut self) -> anyhow::Result<()> {
        if let Some(task) = self.task.as_mut() {
            let result = task.await;
            self.task.take();
            result??;
        }
        Ok(())
    }

    pub async fn shutdown(mut self) -> anyhow::Result<()> {
        self.shutdown.send_replace(true);
        self.stopped().await
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.shutdown.send_replace(true);
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Start the shared transport without installing process-wide signal handlers.
pub async fn start(
    repo: Option<Repository>,
    registry: Registry,
    port: u16,
) -> anyhow::Result<ServerHandle> {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    let authority = listener.local_addr()?.to_string();
    let repo = if let Some(repo) = repo {
        let initial_registry = registry.clone();
        let root = repo.path().to_owned();
        let fixed = repo
            .fixed_saved_record()
            .map(|(namespace, id)| (namespace, id.to_owned()));
        if let Some((namespace, _)) = &fixed {
            anyhow::ensure!(
                namespace == &registry.namespace_id(),
                "Repository registry changed before startup"
            );
        }
        let record = cancellation::blocking(move || {
            if let Some((_, id)) = fixed {
                initial_registry.select_record(&id, &root)
            } else {
                initial_registry
                    .add(root.clone(), true)?
                    .records
                    .into_iter()
                    .find(|record| record.path == root)
                    .ok_or_else(|| anyhow::anyhow!("Initial repository record was not saved"))
            }
        })
        .await?;
        Some(repo.with_saved_record(registry.clone(), record.id))
    } else {
        None
    };
    let initial = if let Some(repo) = &repo {
        repo.execute(Operation::Snapshot).await?
    } else {
        serde_json::Value::Null
    };
    let (changes, _) = watch::channel(initial);
    let store = registry.preferences();
    let loaded = cancellation::blocking(move || store.read()).await?;
    let (preferences, _) = watch::channel(loaded);
    let (shutdown, stopping) = watch::channel(false);
    let state = Arc::new(Bridge {
        repo: Mutex::new(repo),
        registry,
        token: uuid::Uuid::new_v4().to_string(),
        authority,
        changes,
        preferences,
        shutdown: stopping.clone(),
        sessions: Arc::new(Semaphore::new(16)),
    });
    let publisher_state = state.clone();
    let publisher = tokio::spawn(async move {
        let mut preferences = publisher_state.preferences.subscribe();
        loop {
            let delay = Duration::from_millis(preferences.borrow().poll_interval_ms);
            tokio::select! {_=tokio::time::sleep(delay)=>{},changed=preferences.changed()=>{if changed.is_err(){break;}continue;}}
            let store = publisher_state.registry.preferences();
            if let Ok(value) = cancellation::blocking(move || store.read()).await {
                publisher_state.preferences.send_if_modified(|previous| {
                    if *previous == value {
                        false
                    } else {
                        *previous = value;
                        true
                    }
                });
            }

            let current = publisher_state.repo.lock().await;
            if let Some(repo) = current.as_ref()
                && let Ok(snapshot) = repo.execute(Operation::Snapshot).await
            {
                publisher_state.changes.send_if_modified(|previous| {
                    if *previous == snapshot {
                        false
                    } else {
                        *previous = snapshot;
                        true
                    }
                });
            }
        }
    });
    let app = Router::new().route("/ws", get(upgrade));
    #[cfg(not(feature = "embedded-ui"))]
    let app = app.route(
            "/",
            get(|| async {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "The browser frontend is not available in this build. The authenticated WebSocket API remains available at /ws.\n",
                )
            }),
        );
    #[cfg(feature = "embedded-ui")]
    let app = app
        .route("/", get(frontend::index))
        .route("/__bundle", get(frontend::entry))
        .route("/{*path}", get(frontend::asset));
    let app = app
        .layer(middleware::from_fn_with_state(state.clone(), check_host))
        .with_state(state.clone());
    let session_url = format!("http://{}/#token={}", state.authority, state.token);
    let mut stopping = stopping;
    let session_slots = state.sessions.clone();
    let task = tokio::spawn(async move {
        let mut publisher = AbortOnDrop(publisher);
        let result = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = stopping.wait_for(|stopping| *stopping).await;
            })
            .await;
        publisher.0.abort();
        let _ = (&mut publisher.0).await;
        // Upgraded WebSockets are outside axum's connection join; drain them too.
        let _ = tokio::time::timeout(Duration::from_secs(5), session_slots.acquire_many_owned(16))
            .await;
        result
    });
    Ok(ServerHandle {
        session_url,
        shutdown,
        task: Some(task),
    })
}

/// Run the headless CLI server until Ctrl-C or a listener failure.
pub async fn serve(repo: Option<Repository>, registry: Registry, port: u16) -> anyhow::Result<()> {
    let mut signal = cancellation::ShutdownSignal::new()?;
    let mut server = start(repo, registry, port).await?;
    eprintln!("Open {}", server.session_url());
    eprintln!("Repository browser bridge; Ctrl-C to stop. Keep this session URL private.");
    let result = tokio::select! {
        result = signal.received() => result.map(|_| ()).map_err(anyhow::Error::from),
        result = server.stopped() => result,
    };
    let shutdown = server.shutdown().await;
    result?;
    shutdown
}

async fn check_host(State(state): State<Arc<Bridge>>, req: Request, next: Next) -> Response {
    if req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        != Some(&state.authority)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(req).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        format!("default-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self' ws://{}; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'", state.authority)
            .parse()
            .unwrap(),
    );
    response
        .headers_mut()
        .insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    response
}

async fn upgrade(
    State(state): State<Arc<Bridge>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let expected = format!("http://{}", state.authority);
    // Browser WebSockets always carry Origin and must keep the exact same-origin
    // check. Native shells are not browser origins and often cannot send custom
    // WebSocket headers, so an absent Origin is acceptable; the per-session token
    // still authenticates the upgraded socket. A present but wrong Origin is a
    // cross-origin browser request and remains forbidden.
    if headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|origin| origin != expected)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(permit) = state.sessions.clone().try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    ws.max_message_size(65536)
        .max_frame_size(65536)
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            session(socket, state).await;
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Auth {
    token: String,
}

#[derive(Deserialize)]
struct Rpc {
    id: u64,
    repository_id: Option<String>,
    /// Resolves the repository for this request alone, without the selection.
    #[serde(default)]
    repository_path: Option<String>,
    #[serde(flatten)]
    operation: ApplicationOperation,
}

#[derive(Deserialize)]
#[serde(untagged)]
// Repository requests are deserialized once per bridge call; boxing the large
// Operation variant would add indirection at every match site for no hot-path
// benefit.
#[allow(clippy::large_enum_variant)]
enum ApplicationOperation {
    Control(ControlOperation),
    Management(ManagementOperation),
    Repository(Operation),
}

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
enum ControlOperation {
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
enum ManagementOperation {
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
    },
    CanonicalMutationPath {
        path: desktop_core::GitPath,
    },
    TrustRepository {
        path: desktop_core::GitPath,
    },
    OpenRepository {
        path: desktop_core::GitPath,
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
enum LfsRepositoryAction {
    Status {},
    FileTracking { paths: Vec<desktop_core::GitPath> },
    InstallHooks { force: bool },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum CreationStatusAction {
    Detailed {
        include_untracked: bool,
    },
    Context {},
    ConflictDetails {
        kind: desktop_core::StatusConflictKind,
    },
}

fn retained_staging_path_value(path: &std::path::Path) -> serde_json::Value {
    let value = match path.to_str() {
        Some(text) => desktop_core::GitPath::Text(text.to_owned()),
        None => desktop_core::GitPath::Bytes {
            bytes: path.as_os_str().as_encoded_bytes().to_vec(),
        },
    };
    json!(value)
}

/// Run one repository operation against the repository at `path`, resolved for
/// this request alone. The selection lock is held through the operation, as for
/// selected repositories, so a concurrent selection cannot change between the
/// resolution and the execution. `expected_repository`, when present, must match
/// the resolved repository's id.
async fn repository_at_path(
    state: &Bridge,
    path: String,
    environment: Option<&std::collections::BTreeMap<String, Option<String>>>,
) -> anyhow::Result<Repository> {
    let requested = desktop_core::directory_path(desktop_core::GitPath::Text(path))?;
    anyhow::ensure!(requested.is_absolute(), "repository path must be absolute");
    let canonical = cancellation::blocking(move || Ok(requested.canonicalize()?)).await?;
    let selected = {
        let current = cancellation::wait(state.repo.lock()).await?;
        current
            .as_ref()
            .filter(|repo| repo.path() == canonical)
            .cloned()
    };
    match selected {
        Some(repo) => Ok(repo),
        None => {
            let repo = match environment {
                Some(environment) => {
                    Repository::open_with_environment(&canonical, environment).await?
                }
                None => Repository::open(&canonical).await?,
            };
            anyhow::ensure!(
                repo.path() == canonical,
                "select a repository root, not a nested path"
            );
            Ok(repo)
        }
    }
}

async fn execute_repository_at_path(
    state: &Bridge,
    path: String,
    operation: Operation,
    expected_repository: Option<String>,
) -> anyhow::Result<serde_json::Value> {
    let discovery_environment = match &operation {
        Operation::RendererUpdateRefTransaction { environment, .. }
        | Operation::AssistedCommitHead { environment } => Some(environment),
        _ => None,
    };
    let repo = repository_at_path(state, path, discovery_environment).await?;
    if !matches!(operation, Operation::Snapshot)
        && let Some(expected) = expected_repository
    {
        anyhow::ensure!(
            repo.id() == expected,
            "Repository selection changed; refresh before retrying"
        );
    }
    repo.execute(operation).await
}

async fn execute(
    state: &Bridge,
    operation: ApplicationOperation,
    expected_repository: Option<String>,
    repository_path: Option<String>,
) -> anyhow::Result<serde_json::Value> {
    use ManagementOperation::*;
    if let Some(path) = repository_path {
        match operation {
            ApplicationOperation::Repository(operation) => {
                return execute_repository_at_path(state, path, operation, expected_repository)
                    .await;
            }
            ApplicationOperation::Management(RevealRepository) => {
                anyhow::ensure!(
                    expected_repository.is_none(),
                    "explicit file manager requests cannot use a selected-repository binding"
                );
                return desktop_core::reveal_registered_repository(
                    state.registry.clone(),
                    path.into(),
                )
                .await;
            }
            ApplicationOperation::Management(OpenTerminal { name, directory }) => {
                anyhow::ensure!(
                    expected_repository.is_none(),
                    "explicit terminal requests cannot use a selected-repository binding"
                );
                return desktop_core::open_registered_terminal(
                    state.registry.clone(),
                    path.into(),
                    name,
                    directory.into(),
                )
                .await;
            }
            ApplicationOperation::Management(OpenCustomTerminal {
                terminal,
                directory,
            }) => {
                anyhow::ensure!(
                    expected_repository.is_none(),
                    "explicit terminal requests cannot use a selected-repository binding"
                );
                return desktop_core::open_registered_custom_terminal(
                    state.registry.clone(),
                    path.into(),
                    terminal,
                    directory.into(),
                )
                .await;
            }
            ApplicationOperation::Management(OpenEditor {
                path: target,
                editor_name,
            }) => {
                let repository = repository_at_path(state, path, None).await?;
                if let Some(expected) = expected_repository {
                    anyhow::ensure!(
                        repository.id() == expected,
                        "Repository selection changed; refresh before opening an editor"
                    );
                }
                let editor = if let Some(name) = editor_name {
                    desktop_core::ExternalEditor::Named { name }
                } else {
                    cancellation::blocking({
                        let registry = state.registry.clone();
                        move || registry.preferences().read()
                    })
                    .await?
                    .external_editor
                };
                return repository.open_editor(target, editor).await;
            }
            ApplicationOperation::Management(OpenCustomEditor {
                path: target,
                editor,
            }) => {
                let repository = repository_at_path(state, path, None).await?;
                if let Some(expected) = expected_repository {
                    anyhow::ensure!(
                        repository.id() == expected,
                        "Repository selection changed; refresh before opening an editor"
                    );
                }
                return repository.open_desktop_custom_editor(target, editor).await;
            }
            _ => anyhow::bail!("A repository path can only accompany a repository operation"),
        }
    }
    let registry = state.registry.clone();
    match operation {
        ApplicationOperation::Control(_) => {
            anyhow::bail!("control requests must be handled by the session")
        }
        ApplicationOperation::Repository(Operation::Github { request })
            if request.is_auth_status() =>
        {
            desktop_core::execute_github(&std::env::current_dir()?, request).await
        }
        ApplicationOperation::Repository(Operation::LfsToolStatus) => {
            desktop_core::lfs_tool_status(&std::env::current_dir()?).await
        }
        ApplicationOperation::Repository(Operation::LfsInstall {
            scope: desktop_core::LfsInstallScope::Global,
            force,
            skip_repo: true,
            skip_smudge,
        }) => {
            desktop_core::lfs_install(
                &std::env::current_dir()?,
                desktop_core::LfsInstallScope::Global,
                force,
                true,
                skip_smudge,
            )
            .await
        }
        ApplicationOperation::Repository(Operation::GitSettings {
            scope: desktop_core::ConfigScope::Global,
        }) => {
            desktop_core::git_settings(&std::env::current_dir()?, desktop_core::ConfigScope::Global)
                .await
        }
        ApplicationOperation::Repository(Operation::SetGitSetting {
            scope: desktop_core::ConfigScope::Global,
            key,
            value,
        }) => {
            desktop_core::set_git_setting(
                &std::env::current_dir()?,
                desktop_core::ConfigScope::Global,
                &key,
                value,
            )
            .await
        }
        ApplicationOperation::Repository(operation) => {
            let current = cancellation::wait(state.repo.lock()).await?;
            match current.as_ref() {
                Some(repo) => {
                    if !matches!(operation, Operation::Snapshot)
                        && let Some(expected) = expected_repository
                    {
                        anyhow::ensure!(
                            repo.id() == expected,
                            "Repository selection changed; refresh before retrying"
                        );
                    }
                    repo.execute(operation).await
                }
                None if matches!(operation, Operation::Snapshot) => Ok(serde_json::Value::Null),
                None if matches!(&operation,Operation::LfsStatus {paths} if paths.is_empty()) => {
                    desktop_core::lfs_tool_status(&std::env::current_dir()?).await
                }
                None => anyhow::bail!("open, initialize, or clone a repository first"),
            }
        }
        ApplicationOperation::Management(ReleaseComparisonSnapshot { snapshot_id }) => {
            desktop_core::comparison_snapshots::release_owned(&snapshot_id)
        }
        ApplicationOperation::Management(AvailableEditors) => {
            let preferences = cancellation::blocking(move || registry.preferences().read()).await?;
            desktop_core::available_editors(preferences.external_editor).await
        }
        ApplicationOperation::Management(AvailableTerminals) => {
            desktop_core::available_terminals().await
        }
        ApplicationOperation::Management(ValidateCustomIntegration { path }) => {
            desktop_core::validate_custom_integration_path(path).await
        }
        ApplicationOperation::Management(ParseWindowsIntegrationArguments { arguments }) => Ok(
            json!(desktop_core::parse_windows_integration_arguments(arguments).await?),
        ),
        ApplicationOperation::Management(ResolveMacosAppPath { bundle_id }) => Ok(json!(
            desktop_core::resolve_macos_app_path(bundle_id).await?
        )),
        ApplicationOperation::Management(GitForWindowsInstallPath) => {
            desktop_core::git_for_windows_install_path().await
        }
        ApplicationOperation::Management(WindowsCopilotInstallMetadata) => {
            desktop_core::windows_copilot_install_metadata().await
        }
        ApplicationOperation::Management(ReleaseChangelog { channel, limit }) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "release notes requests cannot use a selected-repository binding"
            );
            desktop_core::release_changelog(channel, limit).await
        }
        ApplicationOperation::Management(RevealRepository) => {
            anyhow::bail!("explicit file manager requests require a repository path")
        }
        ApplicationOperation::Management(OpenTerminal { .. }) => {
            anyhow::bail!("explicit terminal requests require a repository path")
        }
        ApplicationOperation::Management(OpenCustomTerminal { .. }) => {
            anyhow::bail!("explicit terminal requests require a repository path")
        }
        ApplicationOperation::Management(OpenGlobalGitConfigEditor { editor_name }) => {
            desktop_core::open_global_git_config_editor(editor_name).await
        }
        ApplicationOperation::Management(OpenCustomGlobalGitConfigEditor { editor }) => {
            desktop_core::open_global_git_config_custom_editor(editor).await
        }
        ApplicationOperation::Management(GitVersion) => {
            Ok(json!(desktop_core::git_version().await?))
        }
        ApplicationOperation::Management(GitGlobalConfigPath) => {
            Ok(json!(desktop_core::git_global_config_path().await?))
        }
        ApplicationOperation::Management(ResolveExecutable { command, path }) => {
            desktop_core::resolve_executable(command, path).await
        }
        ApplicationOperation::Management(OpenCopilotApp {
            executable,
            repository_path,
        }) => desktop_core::open_copilot_app(executable, repository_path).await,
        ApplicationOperation::Management(CopilotProbe { runtime_root }) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "Copilot runtime probes cannot use a selected-repository binding"
            );
            desktop_core::copilot_runtime_probe(runtime_root.as_deref(), None).await
        }
        ApplicationOperation::Management(CopilotListModels { account }) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "Copilot model requests cannot use a selected-repository binding"
            );
            desktop_core::copilot_list_models(account, None).await
        }
        ApplicationOperation::Management(CopilotQuotaSnapshots { account }) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "Copilot quota requests cannot use a selected-repository binding"
            );
            desktop_core::copilot_quota_snapshots(account, None).await
        }
        ApplicationOperation::Management(RendererShellEnv { cwd, shell_kind }) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "hooks shell environment requests cannot use a selected-repository binding"
            );
            desktop_core::renderer_shell_env(cwd, shell_kind).await
        }
        ApplicationOperation::Management(InitializeDesktopRepository {
            path,
            default_branch,
        }) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "Repository initialization does not use a selected-repository binding"
            );
            let path = desktop_core::directory_path(path)?;
            let _current = cancellation::wait(state.repo.lock()).await?;
            desktop_core::initialize_desktop_repository(&path, &default_branch).await?;
            Ok(serde_json::Value::Null)
        }
        ApplicationOperation::Management(RepositoryType { path }) => {
            desktop_core::repository_type(&desktop_core::user_host_path(path)?).await
        }
        ApplicationOperation::Management(DirectoryExists { path }) => Ok(serde_json::json!(
            desktop_core::directory_exists(&desktop_core::user_host_path(path)?).await?
        )),
        ApplicationOperation::Management(PathExists { path }) => Ok(serde_json::json!(
            desktop_core::path_exists(&desktop_core::user_host_path(path)?).await?
        )),
        ApplicationOperation::Management(CloneDestinationStatus { path }) => Ok(serde_json::json!(
            desktop_core::clone_destination_status(&desktop_core::directory_path(path)?).await?
        )),
        ApplicationOperation::Management(CanonicalMutationPath { path }) => Ok(serde_json::json!(
            desktop_core::canonical_mutation_path(&desktop_core::directory_path(path)?).await?
        )),
        ApplicationOperation::Management(TrustRepository { path }) => {
            desktop_core::trust_repository(&desktop_core::directory_path(path)?).await
        }
        ApplicationOperation::Management(OpenEditor { path, editor_name }) => {
            let current = cancellation::wait(state.repo.lock()).await?;
            let repository = current
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("open a repository before launching an editor"))?;
            if let Some(expected) = expected_repository {
                anyhow::ensure!(
                    repository.id() == expected,
                    "Repository selection changed; refresh before opening an editor"
                );
            }
            let editor = if let Some(name) = editor_name {
                desktop_core::ExternalEditor::Named { name }
            } else {
                cancellation::blocking(move || registry.preferences().read())
                    .await?
                    .external_editor
            };
            repository.open_editor(path, editor).await
        }
        ApplicationOperation::Management(OpenCustomEditor { path, editor }) => {
            let current = cancellation::wait(state.repo.lock()).await?;
            let repository = current
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("open a repository before launching an editor"))?;
            let expected = expected_repository.ok_or_else(|| {
                anyhow::anyhow!("custom editor requests require a repository binding")
            })?;
            anyhow::ensure!(
                repository.id() == expected,
                "Repository selection changed; refresh before opening an editor"
            );
            repository.open_desktop_custom_editor(path, editor).await
        }
        ApplicationOperation::Management(GetPreferences) => {
            let store = registry.preferences();
            Ok(serde_json::to_value(
                cancellation::blocking(move || store.read()).await?,
            )?)
        }
        ApplicationOperation::Management(UpdatePreferences { preferences }) => {
            let store = registry.preferences();
            let updated = cancellation::blocking(move || store.update(preferences)).await?;
            state.preferences.send_replace(updated.clone());
            Ok(serde_json::to_value(updated)?)
        }
        ApplicationOperation::Management(ListRepositories) => {
            cancellation::blocking(move || registry.read())
                .await?
                .public_view()
        }
        ApplicationOperation::Management(ListCloneRecoveries {
            report_recovery_status,
        }) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "Clone recovery cannot use a selected-repository binding"
            );
            let mut records =
                cancellation::blocking(move || registry.clone_recovery_records()).await?;
            if !report_recovery_status {
                for record in records
                    .as_array_mut()
                    .ok_or_else(|| anyhow::anyhow!("Clone recovery response is invalid"))?
                {
                    if let Some(record) = record.as_object_mut() {
                        record.remove("recoverable");
                        record.remove("conflicted");
                    }
                }
            }
            Ok(records)
        }
        ApplicationOperation::Management(RecoverClone {
            recovery_id,
            report_retained_staging,
        }) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "Clone recovery cannot use a selected-repository binding"
            );
            anyhow::ensure!(
                uuid::Uuid::parse_str(&recovery_id)
                    .is_ok_and(|value| value.to_string() == recovery_id),
                "Invalid clone recovery ID"
            );
            let (record, retained) =
                desktop_core::recover_selected_clone_with_staging(registry, &recovery_id).await?;
            let response: anyhow::Result<serde_json::Value> = (|| {
                let mut response = serde_json::to_value(record)?;
                if report_retained_staging {
                    response
                        .as_object_mut()
                        .ok_or_else(|| anyhow::anyhow!("Recovered clone response is invalid"))?
                        .insert(
                            "retained_staging".into(),
                            retained_staging_path_value(&retained),
                        );
                }
                Ok(response)
            })();
            response.map_err(|_| {
                anyhow::anyhow!(
                    "Clone was recovered and saved; inspect the destination before retrying"
                )
            })
        }
        ApplicationOperation::Management(RepositorySafeFetchRemotes { path }) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "An explicit repository cannot use a selected-repository binding"
            );
            let requested = desktop_core::directory_path(path)?;
            anyhow::ensure!(requested.is_absolute(), "repository path must be absolute");
            let _current = cancellation::wait(state.repo.lock()).await?;
            desktop_core::safe_fetch_remotes(&requested).await
        }
        ApplicationOperation::Management(RepositoryWorktrees { path }) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "An explicit repository cannot use a selected-repository binding"
            );
            let requested = desktop_core::directory_path(path)?;
            anyhow::ensure!(requested.is_absolute(), "repository path must be absolute");
            let _current = cancellation::wait(state.repo.lock()).await?;
            desktop_core::worktrees_at(&requested).await
        }
        ApplicationOperation::Management(RepositoryWorktreesFromGitDir { path }) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "An explicit repository cannot use a selected-repository binding"
            );
            let requested = desktop_core::directory_path(path)?;
            anyhow::ensure!(requested.is_absolute(), "Git directory must be absolute");
            let _current = cancellation::wait(state.repo.lock()).await?;
            desktop_core::worktrees_from_git_dir(&requested).await
        }
        ApplicationOperation::Management(RepositoryProtectedResources { path }) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "An explicit repository cannot use a selected-repository binding"
            );
            let requested = desktop_core::directory_path(path)?;
            anyhow::ensure!(requested.is_absolute(), "repository path must be absolute");
            let _current = cancellation::wait(state.repo.lock()).await?;
            Ok(serde_json::to_value(
                desktop_core::protected_resources(&requested).await?,
            )?)
        }
        ApplicationOperation::Management(RepositorySafeRemoteUrl { path, name }) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "An explicit repository cannot use a selected-repository binding"
            );
            let requested = desktop_core::directory_path(path)?;
            anyhow::ensure!(requested.is_absolute(), "repository path must be absolute");
            let _current = cancellation::wait(state.repo.lock()).await?;
            desktop_core::safe_remote_url(&requested, &name).await
        }
        ApplicationOperation::Management(RepositorySymbolicRef { path, reference }) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "An explicit repository cannot use a selected-repository binding"
            );
            let requested = desktop_core::directory_path(path)?;
            anyhow::ensure!(requested.is_absolute(), "repository path must be absolute");
            let _current = cancellation::wait(state.repo.lock()).await?;
            desktop_core::symbolic_ref(&requested, &reference).await
        }
        ApplicationOperation::Management(
            operation @ (LfsRepository { .. }
            | GitReadRepositorySetting { .. }
            | GitRepositoryEffectiveIdentity { .. }
            | ManageRepositoryRemote { .. }
            | SetRepositoryDescription { .. }
            | WriteRepositoryCreationFile { .. }
            | RepositoryGitIgnore { .. }
            | ReadRepositoryCreationStatus { .. }
            | CreateInitialCommit { .. }),
        ) => {
            let registry_bound_mutation = matches!(
                operation,
                CreateInitialCommit { .. } | ManageRepositoryRemote { .. }
            );
            let (path, operation) = match operation {
                LfsRepository { path, action } => (
                    path,
                    match action {
                        LfsRepositoryAction::Status {} => Operation::LfsStatus { paths: vec![] },
                        LfsRepositoryAction::FileTracking { paths } => {
                            Operation::LfsFileTracking { paths }
                        }
                        LfsRepositoryAction::InstallHooks { force } => Operation::LfsInstall {
                            scope: desktop_core::LfsInstallScope::Global,
                            force,
                            skip_repo: false,
                            skip_smudge: false,
                        },
                    },
                ),
                GitReadRepositorySetting {
                    path,
                    key,
                    only_local,
                    canonical_bool,
                } => (
                    path,
                    Operation::GitReadSetting {
                        key,
                        only_local,
                        canonical_bool,
                    },
                ),
                GitRepositoryEffectiveIdentity {
                    path,
                    role,
                    environment,
                } => (path, Operation::GitEffectiveIdentity { role, environment }),
                ManageRepositoryRemote { path, action } => {
                    (path, Operation::ManageRemote { action })
                }
                SetRepositoryDescription { path, description } => {
                    (path, Operation::SetGitDescription { description })
                }
                WriteRepositoryCreationFile {
                    path,
                    kind,
                    contents,
                } => (path, Operation::WriteCreationFile { kind, contents }),
                RepositoryGitIgnore { path, action } => (path, Operation::GitIgnore { action }),
                ReadRepositoryCreationStatus { path, action } => (
                    path,
                    match action {
                        CreationStatusAction::Detailed { include_untracked } => {
                            Operation::StatusDetailed { include_untracked }
                        }
                        CreationStatusAction::Context {} => Operation::StatusContext,
                        CreationStatusAction::ConflictDetails { kind } => {
                            Operation::StatusConflictDetails { kind }
                        }
                    },
                ),
                CreateInitialCommit { path, paths } => (path, Operation::InitialCommit { paths }),
                _ => unreachable!(),
            };
            anyhow::ensure!(
                expected_repository.is_none(),
                "An explicit repository cannot use a selected-repository binding"
            );
            let requested = desktop_core::directory_path(path)?;
            anyhow::ensure!(requested.is_absolute(), "repository path must be absolute");
            let canonical = cancellation::blocking(move || Ok(requested.canonicalize()?)).await?;
            // Hold the selection lock through the operation, sharing the selected
            // repository's gate when possible and preventing selection changes.
            let current = cancellation::wait(state.repo.lock()).await?;
            let repo = if let Some(repo) = current.as_ref().filter(|repo| repo.path() == canonical)
            {
                repo.clone()
            } else {
                let mut repo = Repository::open(&canonical).await?;
                anyhow::ensure!(
                    repo.path() == canonical,
                    "select a repository root, not a nested path"
                );
                if registry_bound_mutation {
                    repo = repo.with_registry(registry.clone());
                }
                repo
            };
            repo.execute(operation).await
        }
        ApplicationOperation::Management(RepositoryBinding { path }) => {
            let Ok(requested) = desktop_core::directory_path(path) else {
                return Ok(serde_json::Value::Null);
            };
            if !requested.is_absolute() {
                return Ok(serde_json::Value::Null);
            }
            let canonical =
                cancellation::blocking(move || Ok(requested.canonicalize().ok())).await?;
            let Some(canonical) = canonical else {
                return Ok(serde_json::Value::Null);
            };
            let current = cancellation::wait(state.repo.lock()).await?;
            Ok(match current.as_ref() {
                Some(repo) if canonical == repo.path() => serde_json::json!({"root_id":repo.id()}),
                _ => serde_json::Value::Null,
            })
        }
        ApplicationOperation::Management(ClearRepository) => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "Cannot clear a repository-bound request"
            );
            let mut current = cancellation::wait(state.repo.lock()).await?;
            let registry = registry.clone();
            cancellation::blocking(move || registry.clear_selection()).await?;
            *current = None;
            state.changes.send_replace(serde_json::Value::Null);
            Ok(serde_json::Value::Null)
        }
        ApplicationOperation::Management(ForgetRepository { path }) => {
            cancellation::blocking(move || {
                let path = desktop_core::directory_path(path)?;
                registry.forget(&path.canonicalize().unwrap_or(path))
            })
            .await?
            .public_view()
        }
        ApplicationOperation::Management(OpenWorktree { path }) => {
            let mut current = cancellation::wait(state.repo.lock()).await?;
            let source = current
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("Open a repository before switching worktrees"))?;
            if let Some(expected) = expected_repository {
                anyhow::ensure!(
                    source.id() == expected,
                    "Repository selection changed; review the worktree again"
                );
            }
            let repo = source.open_worktree(path).await?;
            let snapshot = repo.execute(Operation::Snapshot).await?;
            *current = Some(repo);
            state.changes.send_replace(snapshot.clone());
            Ok(snapshot)
        }
        ApplicationOperation::Management(CloneRepository {
            url,
            path,
            branch,
            default_branch,
            recursive,
            report_progress,
            report_retained_staging,
            proxy,
            allow_protocol,
            config_parameters: _,
            account: Some(account),
        }) if report_retained_staging => {
            anyhow::ensure!(
                expected_repository.is_none(),
                "Clone cannot use a selected-repository binding"
            );
            anyhow::ensure!(
                proxy.is_none() && allow_protocol.is_none(),
                "Selected-account clone inspects transport configuration itself"
            );
            let destination = desktop_core::directory_path(path)?;
            let assigned = desktop_core::AccountAssignment::Assigned {
                host: account.host.to_ascii_lowercase(),
                login: account.login.clone(),
                id: account.id,
            };
            let repository = desktop_core::clone_repository_selected(
                registry.clone(),
                &url,
                &destination,
                desktop_core::CloneOptions {
                    branch,
                    default_branch,
                    recursive,
                    report_progress,
                    proxy: None,
                    allow_protocol: None,
                    config_parameters: None,
                    account: None,
                },
                account,
            )
            .await?;
            let finished: anyhow::Result<serde_json::Value> = async {
                let account_view = repository.execute(Operation::RepositoryAccount).await?;
                let bound_record = account_view["scope_id"].as_str().ok_or_else(|| anyhow::anyhow!("Clone account binding is unavailable"))?.to_owned();
                let snapshot = repository.execute(Operation::Snapshot).await?;
                let root = repository.path().to_owned();
                let saved = registry.clone();
                let record_root = root.clone();
                let record = cancellation::blocking(move || saved.record_for_path(&record_root)).await?
                    .ok_or_else(|| anyhow::anyhow!("Clone account is unavailable"))?;
                anyhow::ensure!(record.id == bound_record && record.account.assignment == assigned, "Clone account changed after completion");
                // Cross-version selection remains explicit.
                let mut response = json!({"kind":"clone_completed_unselected", "record":record, "snapshot":snapshot});
                if report_retained_staging {
                    let path = repository.retained_clone_staging().ok_or_else(|| anyhow::anyhow!("Clone staging path is unavailable"))?;
                    response.as_object_mut().ok_or_else(|| anyhow::anyhow!("Clone response is invalid"))?
                        .insert("retained_staging".into(), retained_staging_path_value(path));
                }
                Ok(response)
            }.await;
            finished.map_err(|_| {
                anyhow::anyhow!(
                    "Clone completed and was saved; inspect the destination before retrying"
                )
            })
        }
        ApplicationOperation::Management(operation) => {
            let selecting = matches!(operation, SelectRepository { .. });
            let repo = match operation {
                OpenRepository { path } | SelectRepository { path } => {
                    Repository::open(&desktop_core::directory_path(path)?).await?
                }
                InitRepository { path } => {
                    desktop_core::initialize(&desktop_core::directory_path(path)?).await?
                }
                CloneRepository {
                    url,
                    path,
                    branch,
                    default_branch,
                    recursive,
                    report_progress,
                    report_retained_staging,
                    proxy,
                    allow_protocol,
                    config_parameters,
                    account,
                } => {
                    anyhow::ensure!(
                        !report_retained_staging,
                        "Retained staging is available only for selected-account clones"
                    );
                    let destination = desktop_core::directory_path(path)?;
                    let options = desktop_core::CloneOptions {
                        branch,
                        default_branch,
                        recursive,
                        report_progress,
                        proxy,
                        allow_protocol,
                        config_parameters,
                        account,
                    };
                    desktop_core::clone_repository_with_options(&url, &destination, options).await?
                }
                _ => unreachable!("handled above"),
            };
            let root = repo.path().to_owned();
            let mut current = cancellation::wait(state.repo.lock()).await?;
            let update_registry = registry.clone();
            let saved = cancellation::blocking(move || {
                if selecting {
                    update_registry.select(root)
                } else {
                    update_registry.add(root, true)
                }
            })
            .await?;
            let id = saved
                .records
                .iter()
                .find(|record| record.path == repo.path())
                .ok_or_else(|| anyhow::anyhow!("Selected repository record was not saved"))?
                .id
                .clone();
            let repo = repo.with_saved_record(registry, id);
            let snapshot = repo.execute(Operation::Snapshot).await?;
            *current = Some(repo);
            state.changes.send_replace(snapshot.clone());
            Ok(snapshot)
        }
    }
}

async fn session(mut socket: WebSocket, state: Arc<Bridge>) {
    let mut stopping = state.shutdown.clone();
    let first = tokio::select! {
        _ = async { let _ = stopping.wait_for(|stopping| *stopping).await; } => return,
        first = tokio::time::timeout(Duration::from_secs(5), socket.recv()) => first,
    };
    let authenticated = match first {
        Ok(Some(Ok(Message::Text(text)))) => {
            serde_json::from_str::<Auth>(&text).is_ok_and(|auth| auth.token == state.token)
        }
        _ => false,
    };
    if !authenticated {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: 1008,
                reason: "invalid session".into(),
            })))
            .await;
        return;
    }
    // Capabilities come from the common application service so the bridge
    // and GUI never drift (still version 3, still `{cancel,max_pending}`).
    let svc = ApplicationService::new();
    let caps = svc.capabilities();
    if socket
        .send(Message::Text(
            json!({"ready":true,"version":BACKEND_VERSION,"capabilities":{"cancel":caps.cancel,"max_pending":caps.max_pending}})
                .to_string()
                .into(),
        ))
        .await
        .is_err()
    {
        return;
    }
    let mut changes = state.changes.subscribe();
    let mut preferences = state.preferences.subscribe();
    let mut active: Option<Active> = None;
    // RAII also covers early returns while writing replies or closing sockets.
    struct ComparisonSession(Arc<desktop_core::comparison_snapshots::Owner>);
    impl Drop for ComparisonSession {
        fn drop(&mut self) {
            self.0.close();
        }
    }
    let comparison_owner = ComparisonSession(desktop_core::comparison_snapshots::Owner::new());
    let (hook_events, mut hook_events_rx) =
        mpsc::channel::<(u64, desktop_core::hook_progress::CommitEvent)>(64);
    let mut verification_reads = JoinSet::<serde_json::Value>::new();
    let mut queue = VecDeque::<Rpc>::new();
    'session: loop {
        if active.is_none()
            && let Some(rpc) = queue.pop_front()
        {
            active = Some(Active::new(
                state.clone(),
                rpc,
                hook_events.clone(),
                comparison_owner.0.clone(),
            ));
        }
        let message = tokio::select! {
            biased;
            _ = async { let _ = stopping.wait_for(|stopping| *stopping).await; } => break,
            result = async {
                match active.as_mut() {
                    Some(job) => job.future.as_mut().await,
                    None => std::future::pending().await,
                }
            } => {
                active.take();
                while let Ok((request_id, event)) = hook_events_rx.try_recv() {
                    if !send(&mut socket, commit_event_value(request_id, event), &state).await { break 'session; }
                }
                if !send(&mut socket, result, &state).await {break;}
                continue;
            },
            Some((request_id, event)) = hook_events_rx.recv() => {
                if !send(&mut socket, commit_event_value(request_id, event), &state).await { break; }
                continue;
            },
            Some(result) = verification_reads.join_next(), if !verification_reads.is_empty() => {
                let response = result.unwrap_or_else(|_| json!({"id":null,"error":"verification read task failed"}));
                if !send(&mut socket, response, &state).await { break; }
                continue;
            },
            message = socket.recv() => match message { Some(Ok(message)) => message, _ => break },
            changed=preferences.changed()=>{
                if changed.is_err(){break;}
                let value=preferences.borrow_and_update().clone();
                if !send(&mut socket, json!({"event":"preferences_changed","preferences":value}), &state).await {break;}
                continue;
            },
            changed = changes.changed() => {
                if changed.is_err() { break; }
                let snapshot = changes.borrow_and_update().clone();
                if !send(&mut socket, json!({"event":"repository_changed","snapshot":snapshot}), &state).await {break;}
                continue;
            }
        };
        let Message::Text(text) = message else {
            if matches!(message, Message::Close(_)) {
                break;
            }
            continue;
        };
        let parsed = serde_json::from_str::<serde_json::Value>(&text).ok();
        let id = parsed
            .as_ref()
            .and_then(|value| value.get("id"))
            .and_then(serde_json::Value::as_u64);
        if id.is_some_and(|id| {
            active.as_ref().is_some_and(|job| job.id == id) || queue.iter().any(|rpc| rpc.id == id)
        }) {
            let _ = send(
                &mut socket,
                json!({"id":null,"error":"duplicate in-flight request id"}),
                &state,
            )
            .await;
            break;
        }
        // No typed operation accepts a top-level `program` field. Check it
        // explicitly because internally tagged unit variants otherwise ignore
        // unexpected keys while serde's untagged operation enum is matched.
        let request = parsed.and_then(|value| {
            if value.get("program").is_some() {
                return None;
            }
            serde_json::from_value::<Rpc>(value).ok()
        });
        let response = match request {
            Some(Rpc {
                id,
                operation:
                    ApplicationOperation::Control(ControlOperation::HookDecision {
                        request_id,
                        decision_id,
                        ignore_failure,
                    }),
                ..
            }) => {
                let accepted = active.as_ref().is_some_and(|job| job.id == request_id)
                    && desktop_core::hook_decision::resolve(&decision_id, ignore_failure);
                json!({"id":id,"result":{"accepted":accepted}})
            }
            Some(Rpc {
                id,
                operation:
                    ApplicationOperation::Control(ControlOperation::AskpassReply {
                        request_id,
                        prompt_id,
                        secret,
                    }),
                ..
            }) => {
                let accepted = active.as_ref().is_some_and(|job| job.id == request_id)
                    && desktop_core::askpass::resolve(&prompt_id, secret);
                json!({"id":id,"result":{"accepted":accepted}})
            }
            Some(Rpc {
                id,
                operation: ApplicationOperation::Control(ControlOperation::Cancel { request_id }),
                ..
            }) => {
                let status = if let Some(job) = active.as_ref().filter(|job| job.id == request_id) {
                    job.cancellation.cancel();
                    "requested"
                } else if let Some(index) = queue.iter().position(|rpc| rpc.id == request_id) {
                    queue.remove(index);
                    if !send(&mut socket, cancelled(request_id), &state).await {
                        break;
                    }
                    "queued"
                } else {
                    "not_found"
                };
                json!({"id":id,"result":{"request_id":request_id,"status":status}})
            }
            Some(rpc) => {
                let verification_read = active.as_ref().is_some_and(|job| job.verification_reads)
                    && matches!(
                        rpc.operation,
                        ApplicationOperation::Repository(
                            Operation::AssistedCommitHead { .. }
                                | Operation::AssistedCommitIndexState { .. }
                                | Operation::AssistedCommitRealpath { .. }
                                | Operation::AssistedCommitStat { .. }
                                | Operation::AssistedCommitReadFile { .. }
                                | Operation::AssistedCommitReadLink { .. }
                                | Operation::AssistedCommitVerifiedRead { .. }
                                | Operation::AssistedCommitVerifiedReadMany { .. }
                                | Operation::AssistedCommitSelectedFileState { .. }
                                | Operation::AssistedCommitReadDir { .. }
                                | Operation::AssistedCommitPushParentsVerify { .. }
                                | Operation::AssistedCommitSelectedFilesVerify { .. }
                                | Operation::AssistedCommitPushDirectoryScan { .. }
                                | Operation::AssistedCommitFenceVerify { .. }
                                | Operation::AssistedCommitFenceVerifyMany { .. }
                        )
                    );
                if verification_read && verification_reads.len() < 8 {
                    let state = state.clone();
                    let cancellation = active.as_ref().map(|job| job.cancellation.clone());
                    verification_reads.spawn(async move {
                        let work = async move {
                            match execute(
                                &state,
                                rpc.operation,
                                rpc.repository_id,
                                rpc.repository_path,
                            )
                            .await
                            {
                                Ok(result) => json!({"id":rpc.id,"result":result}),
                                Err(error) => json!({"id":rpc.id,"error":error.to_string()}),
                            }
                        };
                        match cancellation {
                            Some(cancellation) => cancellation.scope(work).await,
                            None => work.await,
                        }
                    });
                    continue;
                }
                if queue.len() + usize::from(active.is_some()) < 32 {
                    queue.push_back(rpc);
                    continue;
                }
                json!({"id":rpc.id,"error":"too many pending requests; wait for current work to finish","error_code":"queue_full"})
            }
            None => json!({"id":id,"error":"invalid typed repository request"}),
        };
        if !send(&mut socket, response, &state).await {
            break;
        }
    }
    verification_reads.abort_all();
    while verification_reads.join_next().await.is_some() {}
    if let Some(mut job) = active.take() {
        job.cancellation.cancel();
        if job.clone_write {
            // Keep polling blocking filesystem work after disconnect; dropping
            // its future does not stop an already running spawn_blocking task.
            let _ = job.future.as_mut().await;
        } else {
            let _ = tokio::time::timeout(Duration::from_secs(3), job.future.as_mut()).await;
        }
    }
}

async fn send(socket: &mut WebSocket, value: serde_json::Value, state: &Bridge) -> bool {
    let mut stopping = state.shutdown.clone();
    tokio::select! {
        _ = async { let _ = stopping.wait_for(|stopping| *stopping).await; } => false,
        result = tokio::time::timeout(Duration::from_secs(5), socket.send(Message::Text(value.to_string().into()))) => matches!(result, Ok(Ok(()))),
    }
}

fn cancelled(id: u64) -> serde_json::Value {
    cancelled_message(id, cancellation::CANCELLED)
}
fn cancelled_message(id: u64, message: &str) -> serde_json::Value {
    json!({"id":id,"error":message,"error_code":"cancelled"})
}

fn commit_event_value(
    request_id: u64,
    event: desktop_core::hook_progress::CommitEvent,
) -> serde_json::Value {
    use desktop_core::hook_progress::CommitEvent;
    match event {
        CommitEvent::Hook(event) => {
            json!({"event":"commit_hook_progress","request_id":request_id,"checkpoint_id":event.checkpoint_id,"hook_name":event.hook_name,"status":event.status})
        }
        CommitEvent::HookDecision {
            decision_id,
            output,
            hook_name,
        } => {
            let mut payload = json!({"event":"hook_decision", "request_id":request_id, "decision_id":decision_id, "output":output});
            if let Some(hook_name) = hook_name {
                payload["hook_name"] = json!(hook_name);
            }
            payload
        }
        CommitEvent::Output {
            checkpoint_id,
            stream,
            data,
        } => {
            json!({"event":"commit_output","request_id":request_id,"checkpoint_id":checkpoint_id,"stream":stream,"data":data})
        }
        CommitEvent::FetchOutput { stream, data } => {
            json!({"event":"fetch_output","request_id":request_id,"stream":stream,"data":data})
        }
        CommitEvent::AskpassPrompt { prompt_id, prompt } => {
            json!({"event":"askpass_prompt","request_id":request_id,"prompt_id":prompt_id,"prompt":prompt})
        }
    }
}

struct Active {
    id: u64,
    clone_write: bool,
    verification_reads: bool,
    cancellation: Cancellation,
    future: Pin<Box<dyn Future<Output = serde_json::Value> + Send>>,
}
impl Active {
    fn new(
        state: Arc<Bridge>,
        rpc: Rpc,
        events: mpsc::Sender<(u64, desktop_core::hook_progress::CommitEvent)>,
        comparison_owner: Arc<desktop_core::comparison_snapshots::Owner>,
    ) -> Self {
        let clone_write = matches!(
            &rpc.operation,
            ApplicationOperation::Management(
                ManagementOperation::CloneRepository { .. }
                    | ManagementOperation::RecoverClone { .. }
            )
        );
        let verification_reads = matches!(
            &rpc.operation,
            ApplicationOperation::Repository(
                Operation::RendererUpdateRefTransaction { .. } | Operation::RendererPush { .. }
            )
        );
        let cancellation = Cancellation::default();
        let request_cancellation = cancellation.clone();
        let request_id = rpc.id;
        let future = Box::pin(desktop_core::comparison_snapshots::scope(
            comparison_owner,
            cancellation
                .clone()
                .scope(desktop_core::hook_progress::scope(
                    events,
                    request_id,
                    async move {
                        let result = match request_cancellation.check() {
                            Ok(()) => {
                                execute(
                                    &state,
                                    rpc.operation,
                                    rpc.repository_id,
                                    rpc.repository_path,
                                )
                                .await
                            }
                            Err(error) => Err(error),
                        };
                        if request_cancellation.is_cancelled() {
                            return cancelled_message(rpc.id, request_cancellation.message());
                        }
                        match result {
                            Ok(result) => json!({"id":rpc.id,"result":result}),
                            Err(error) => json!({"id":rpc.id,"error":error.to_string()}),
                        }
                    },
                )),
        ));
        Self {
            id: rpc.id,
            clone_write,
            verification_reads,
            cancellation,
            future,
        }
    }
}
impl Drop for Active {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

#[cfg(test)]
mod retained_staging_tests {
    use super::*;

    #[test]
    fn text_path_keeps_the_existing_git_path_shape() {
        assert_eq!(
            retained_staging_path_value(std::path::Path::new("/tmp/stage")),
            json!("/tmp/stage")
        );
    }

    #[test]
    fn hook_decision_event_preserves_optional_hook_identity() {
        let decision_id = "decision".to_owned();
        for hook_name in [None, Some("pre-push")] {
            let event = commit_event_value(
                42,
                desktop_core::hook_progress::CommitEvent::HookDecision {
                    decision_id: decision_id.clone(),
                    output: String::new(),
                    hook_name,
                },
            );
            assert_eq!(event["request_id"], 42);
            assert_eq!(
                event.get("hook_name").and_then(serde_json::Value::as_str),
                hook_name
            );
            assert_eq!(event.get("hook_name").is_some(), hook_name.is_some());
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_path_round_trips_without_losing_bytes() {
        use std::os::unix::ffi::OsStringExt;
        let bytes = b"/tmp/clone-\xff".to_vec();
        let path = std::path::PathBuf::from(std::ffi::OsString::from_vec(bytes.clone()));
        let value = retained_staging_path_value(&path);
        assert_eq!(value, json!({"bytes": bytes}));
        let decoded: desktop_core::GitPath = serde_json::from_value(value).unwrap();
        assert_eq!(desktop_core::directory_path(decoded).unwrap(), path);
    }
}

#[cfg(test)]
mod repository_open_audit_tests {
    use super::*;
    use std::{
        collections::BTreeMap,
        fs,
        path::{Path, PathBuf},
        process::Command,
    };
    use tokio::sync::watch;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let directory = std::env::temp_dir().join(format!(
                "desktop-repository-open-audit-{}",
                uuid::Uuid::new_v4()
            ));
            let repository = directory.join("repository");
            fs::create_dir_all(&repository).unwrap();
            let fixture = Self(directory);
            fixture.git(&["init", "-q", "-b", "main"]);
            fixture.git(&["config", "user.name", "Test"]);
            fixture.git(&["config", "user.email", "test@example.invalid"]);
            fixture
        }

        fn repository(&self) -> PathBuf {
            self.0.join("repository")
        }

        fn canonical_repository(&self) -> PathBuf {
            self.repository().canonicalize().unwrap()
        }

        fn nested(&self) -> PathBuf {
            let nested = self.repository().join("nested").join("deeper");
            fs::create_dir_all(&nested).unwrap();
            nested
        }

        fn registry_path(&self) -> PathBuf {
            self.0.join("registry.json")
        }

        fn bridge(&self, selected: Option<Repository>) -> Bridge {
            let (changes, _) = watch::channel(serde_json::Value::Null);
            let (preferences, _) = watch::channel(desktop_core::Preferences::default());
            let (_, shutdown) = watch::channel(false);
            Bridge {
                repo: Mutex::new(selected),
                registry: Registry::new(self.registry_path()),
                token: "repository-open-audit".into(),
                authority: "127.0.0.1:0".into(),
                changes,
                preferences,
                shutdown,
                sessions: Arc::new(Semaphore::new(1)),
            }
        }

        fn git(&self, args: &[&str]) -> String {
            let output = Command::new("git")
                .arg("-C")
                .arg(self.repository())
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().into()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn path_text(path: &Path) -> String {
        path.to_str().unwrap().to_owned()
    }

    fn git_path(path: &Path) -> desktop_core::GitPath {
        desktop_core::GitPath::Text(path_text(path))
    }

    #[tokio::test]
    async fn core_open_discovers_the_canonical_root_from_root_or_nested_input() {
        let fixture = Fixture::new();
        let root = fixture.canonical_repository();
        let nested = fixture.nested();

        for input in [root.as_path(), nested.as_path()] {
            let opened = Repository::open(input).await.unwrap();
            assert_eq!(opened.path(), root.as_path());
        }
    }

    #[tokio::test]
    async fn linked_worktrees_are_independent_canonical_roots() {
        let fixture = Fixture::new();
        fs::write(fixture.repository().join("file"), "content\n").unwrap();
        fixture.git(&["add", "file"]);
        fixture.git(&["commit", "-qm", "initial"]);
        let linked = fixture.0.join("linked-worktree");
        fixture.git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            linked.to_str().unwrap(),
        ]);
        let linked = linked.canonicalize().unwrap();
        let nested = linked.join("nested");
        fs::create_dir(&nested).unwrap();

        let opened = Repository::open(&nested).await.unwrap();
        assert_eq!(opened.path(), linked.as_path());

        let state = fixture.bridge(None);
        let opened = repository_at_path(&state, path_text(&linked), None)
            .await
            .unwrap();
        assert_eq!(opened.path(), linked.as_path());
        let main = repository_at_path(&state, path_text(&fixture.canonical_repository()), None)
            .await
            .unwrap();
        assert_eq!(main.path(), fixture.canonical_repository().as_path());
    }

    #[tokio::test]
    async fn repository_at_path_accepts_only_the_canonical_root() {
        let fixture = Fixture::new();
        let root = fixture.canonical_repository();
        let state = fixture.bridge(None);

        let opened = repository_at_path(&state, path_text(&root), None)
            .await
            .unwrap();
        assert_eq!(opened.path(), root.as_path());

        let error = repository_at_path(&state, path_text(&fixture.nested()), None)
            .await
            .err()
            .expect("nested repository path unexpectedly succeeded");
        assert_eq!(
            error.to_string(),
            "select a repository root, not a nested path"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn repository_at_path_canonicalizes_symlink_aliases_before_the_root_check() {
        use std::os::unix::fs::symlink;

        let fixture = Fixture::new();
        let root = fixture.canonical_repository();
        let nested = fixture.nested();
        let root_alias = fixture.0.join("root-alias");
        let nested_alias = fixture.0.join("nested-alias");
        symlink(&root, &root_alias).unwrap();
        symlink(&nested, &nested_alias).unwrap();
        let state = fixture.bridge(None);

        let opened = repository_at_path(&state, path_text(&root_alias), None)
            .await
            .unwrap();
        assert_eq!(opened.path(), root.as_path());

        let error = repository_at_path(&state, path_text(&nested_alias), None)
            .await
            .err()
            .expect("nested symlink alias unexpectedly succeeded");
        assert_eq!(
            error.to_string(),
            "select a repository root, not a nested path"
        );
    }

    #[tokio::test]
    async fn explicit_repository_operations_repeat_the_root_only_policy() {
        let fixture = Fixture::new();
        let root = fixture.canonical_repository();
        let state = fixture.bridge(None);
        let description = |path: &Path| {
            ApplicationOperation::Management(ManagementOperation::SetRepositoryDescription {
                path: git_path(path),
                description: "repository open audit".into(),
            })
        };

        execute(&state, description(&root), None, None)
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(fixture.repository().join(".git").join("description")).unwrap(),
            "repository open audit"
        );

        let error = execute(&state, description(&fixture.nested()), None, None)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "select a repository root, not a nested path"
        );
    }

    #[tokio::test]
    async fn repository_at_path_reuses_the_exact_selected_root_without_rediscovery() {
        let fixture = Fixture::new();
        let root = fixture.canonical_repository();
        let selected = Repository::open(&root).await.unwrap();
        let state = fixture.bridge(Some(selected));
        fs::rename(
            fixture.repository().join(".git"),
            fixture.repository().join(".git-retired"),
        )
        .unwrap();
        let environment = BTreeMap::from([(
            "GIT_DIR".to_string(),
            Some(fixture.0.join("missing-git-dir").display().to_string()),
        )]);

        let reused = repository_at_path(&state, path_text(&root), Some(&environment))
            .await
            .unwrap();
        assert_eq!(reused.path(), root.as_path());

        let unselected = fixture.bridge(None);
        let error = repository_at_path(&unselected, path_text(&root), None)
            .await
            .err()
            .expect("unselected repository unexpectedly rediscovered");
        assert!(
            error.to_string().contains("not a working tree"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn registry_bound_explicit_remote_mutations_read_the_registry_before_git() {
        let fixture = Fixture::new();
        let root = fixture.canonical_repository();
        fixture.git(&["remote", "add", "origin", "https://example.invalid/one.git"]);
        let registry = Registry::new(fixture.registry_path());
        registry.add(root.clone(), false).unwrap();
        let state = fixture.bridge(None);
        let set_url = |url: &str| {
            ApplicationOperation::Management(ManagementOperation::ManageRepositoryRemote {
                path: git_path(&root),
                action: desktop_core::ManagedRemoteAction::SetUrl {
                    name: "origin".into(),
                    url: url.into(),
                },
            })
        };

        execute(
            &state,
            set_url("https://example.invalid/two.git"),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            fixture.git(&["remote", "get-url", "origin"]),
            "https://example.invalid/two.git"
        );

        fs::write(fixture.registry_path(), "not json").unwrap();
        let error = execute(
            &state,
            set_url("https://example.invalid/three.git"),
            None,
            None,
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("read repository registry"),
            "{error:#}"
        );
        assert_eq!(
            fixture.git(&["remote", "get-url", "origin"]),
            "https://example.invalid/two.git"
        );

        let unbound = Repository::open(&root).await.unwrap();
        unbound
            .execute(Operation::ManageRemote {
                action: desktop_core::ManagedRemoteAction::SetUrl {
                    name: "origin".into(),
                    url: "https://example.invalid/three.git".into(),
                },
            })
            .await
            .unwrap();
        assert_eq!(
            fixture.git(&["remote", "get-url", "origin"]),
            "https://example.invalid/three.git"
        );
    }

    #[tokio::test]
    async fn assisted_head_environment_is_applied_to_explicit_path_discovery() {
        let fixture = Fixture::new();
        let root = fixture.canonical_repository();
        let state = fixture.bridge(None);
        let baseline = repository_at_path(&state, path_text(&root), None)
            .await
            .unwrap();
        assert_eq!(baseline.path(), root.as_path());
        let environment = BTreeMap::from([(
            "GIT_DIR".to_string(),
            Some(fixture.0.join("missing-git-dir").display().to_string()),
        )]);

        let error = execute_repository_at_path(
            &state,
            path_text(&root),
            Operation::AssistedCommitHead { environment },
            None,
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("not a working tree"),
            "{error:#}"
        );
    }
}
