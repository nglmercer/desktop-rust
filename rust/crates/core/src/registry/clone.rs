use super::*;
use crate::{Repository, accounts::StoredAccount, args, process};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub async fn clone_repository(url: &str, path: &Path) -> Result<Repository> {
    clone_repository_with_options(url, path, CloneOptions::default()).await
}

/// Clone options accepted by the native clone endpoint. Defaults preserve the
/// original endpoint's behavior for existing callers.
#[derive(Default)]
pub struct CloneOptions {
    pub branch: Option<String>,
    pub default_branch: Option<String>,
    pub recursive: bool,
    pub report_progress: bool,
    pub proxy: Option<crate::RendererProxy>,
    pub allow_protocol: Option<String>,
    /// Renderer-supplied `GIT_CONFIG_PARAMETERS` applied after the environment
    /// scrub in every credential arrangement.
    pub config_parameters: Option<String>,
    /// An explicitly chosen stored account for a repository that cannot yet
    /// resolve its saved assignment. Only the identity crosses this boundary;
    /// the credential broker opens the stored session natively.
    pub account: Option<CloneAccount>,
}

/// An explicitly selected stored account; its numeric actor is verified before
/// any clone transport receives credentials.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CloneAccount {
    pub host: String,
    pub login: String,
    pub id: u64,
}

/// Clone privately with a selected account. A write-ahead recovery record
/// precedes transport and publication never replaces data.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) async fn clone_repository_selected_unavailable_implementation(
    registry: Registry,
    url: &str,
    path: &Path,
    options: CloneOptions,
    account: CloneAccount,
) -> Result<Repository> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    anyhow::ensure!(
        !options.recursive,
        "Selected-account recursive clones are not supported yet"
    );
    for value in [&options.branch, &options.default_branch]
        .into_iter()
        .flatten()
    {
        anyhow::ensure!(
            !value.is_empty()
                && value.len() <= 4096
                && !value.starts_with('-')
                && !value.chars().any(char::is_control),
            "Invalid clone branch"
        );
    }
    let destination = canonical_clone_destination(path)?;
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .context("Cannot inspect the user's home directory")?;
    let home = fs::canonicalize(home).context("Cannot inspect the user's home directory")?;
    ensure_clone_destination_outside_sensitive_home(&destination, &home)?;
    match fs::symlink_metadata(&destination) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Ok(_) => bail!("Selected-account clone requires a destination that does not yet exist"),
        Err(error) => return Err(error).context("Cannot inspect clone destination"),
    }
    let parent = destination
        .parent()
        .context("repository needs a parent directory")?;
    let parent_handle = std::sync::Arc::new(
        open_clone_parent(parent)
            .context("Selected-account clone requires an existing destination parent")?,
    );
    let parent_metadata = parent_handle.metadata()?;
    let pinned_parent = pinned_clone_directory(&parent_handle, Path::new("/proc"))?;
    let host = account.host.to_ascii_lowercase();
    let chosen = crate::github_api::ChosenAccount {
        host: &host,
        login: &account.login,
        id: Some(account.id),
    };
    crate::git_credentials::clone::verify_clone_account(&pinned_parent, url, chosen).await?;
    let rewritten = process::run(
        &pinned_parent,
        &args(&["ls-remote", "--get-url", "--", url]),
    )
    .await?;
    anyhow::ensure!(
        rewritten.code == 0 && rewritten.stdout.strip_suffix(b"\n") == Some(url.as_bytes()),
        "Selected-account clone does not support URL rewrites"
    );
    revalidate_clone_parent(&parent_handle, parent, &home)?;
    let clone_id = uuid::Uuid::new_v4().to_string();
    let container = parent.join(format!(".desktop-clone-{clone_id}"));
    let anchored_container = pinned_parent.join(
        container
            .file_name()
            .context("Invalid clone staging name")?,
    );
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&anchored_container)
        .context("Cannot create private clone staging directory")?;
    macro_rules! staging_try {
        ($operation:expr) => {
            $operation.with_context(|| {
                format!(
                    "Clone staging is retained for inspection at {}",
                    container.display()
                )
            })?
        };
    }
    let container_handle = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&anchored_container)
    {
        Ok(handle) => std::sync::Arc::new(handle),
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "Cannot pin clone staging container; inspect {}",
                    container.display()
                )
            });
        }
    };
    let container_metadata = staging_try!(container_handle.metadata());
    staging_try!(verify_clone_identity(
        &container,
        container_metadata.dev(),
        container_metadata.ino()
    ));
    let pinned_container = staging_try!(pinned_clone_directory(
        &container_handle,
        Path::new("/proc")
    ));
    let stage = container.join("repository");
    let anchored_stage = pinned_container.join("repository");
    staging_try!(
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&anchored_stage)
            .context("Cannot create private clone staging repository")
    );
    let stage_handle = std::sync::Arc::new(staging_try!(
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&anchored_stage)
            .context("Cannot pin clone staging directory")
    ));
    let metadata = staging_try!(stage_handle.metadata());
    anyhow::ensure!(metadata.is_dir(), "Clone staging path is not a directory");
    staging_try!(verify_clone_identity(
        &stage,
        metadata.dev(),
        metadata.ino()
    ));
    let pinned_stage = staging_try!(pinned_clone_directory(&stage_handle, Path::new("/proc")));
    staging_try!(container_handle.sync_all());
    staging_try!(parent_handle.sync_all());
    let stored = StoredAccount {
        revision: 1,
        assignment: crate::AccountAssignment::Assigned {
            host: host.clone(),
            login: account.login.clone(),
            id: account.id,
        },
        association: None,
        source_remote: Some("origin".into()),
    };
    let mut intent = CloneIntent {
        id: clone_id,
        phase: "downloading".into(),
        url: url.to_owned(),
        certificate: None,
        stage: stage.clone(),
        destination: destination.clone(),
        device: metadata.dev(),
        inode: metadata.ino(),
        parent_identity: Some((parent_metadata.dev(), parent_metadata.ino())),
        account: stored.clone(),
    };
    let initial_registry = registry.clone();
    let initial_intent = intent.clone();
    crate::cancellation::blocking(move || initial_registry.begin_clone_intent(initial_intent))
        .await
        .with_context(|| {
            format!(
                "Clone staging could not be recorded; inspect {}",
                stage.display()
            )
        })?;
    let work = async {
        crate::git_credentials::clone::clone_no_checkout(
            &pinned_parent,
            url,
            &pinned_stage,
            &stage_handle,
            &container_handle,
            &container,
            options.branch.as_deref(),
            options.default_branch.as_deref(),
            chosen,
            options.report_progress,
        )
        .await?;
        verify_clone_identity(&stage, intent.device, intent.inode)?;
        let phase_registry = registry.clone();
        let phase_intent = intent.clone();
        crate::cancellation::blocking(move || {
            phase_registry.advance_clone_intent(&phase_intent, "downloading", "checkout", None)
        })
        .await?;
        intent.phase = "checkout".into();
        // Templates are installed after the provisional broker has stopped.
        let init =
            process::initialization_command(&pinned_stage, &args(&["init", "--quiet"])).await?;
        anyhow::ensure!(init.code == 0, "Cannot install clone templates");
        let mut repository = Repository::open_pinned(&pinned_stage).await?;
        anyhow::ensure!(repository.path() == stage, "Clone staging path changed");
        verify_clone_identity(&stage, intent.device, intent.inode)?;
        // All repository subprocesses and the temporary saved-record binding
        // use the held descriptor, even if the staging pathname is renamed.
        repository.path = pinned_stage.clone();
        let origin =
            process::run(&pinned_stage, &args(&["remote", "get-url", "--", "origin"])).await?;
        anyhow::ensure!(
            origin.code == 0 && origin.stdout.strip_suffix(b"\n") == Some(url.as_bytes()),
            "Clone source changed during checkout"
        );
        let temporary_registry = Registry::new(pinned_container.join("registry.json"))
            .with_owned_handles(vec![container_handle.clone(), stage_handle.clone()]);
        let save_registry = temporary_registry.clone();
        let save_stage = pinned_stage.clone();
        let save_account = stored.clone();
        let record = crate::cancellation::blocking(move || {
            save_registry.add_assigned_clone(save_stage, save_account)
        })
        .await?;
        let repository = repository.with_saved_record(temporary_registry, record.id);
        let _lock = repository.stash_lock().await?;
        let state = repository.account_state().await?;
        anyhow::ensure!(
            state.view.assignment == stored.assignment,
            "Clone account changed before checkout"
        );
        let basis = state.view.basis;
        let head = process::run(&pinned_stage, &args(&["rev-parse", "--verify", "HEAD"])).await?;
        if head.code != 0 {
            let symbolic =
                process::run(&pinned_stage, &args(&["symbolic-ref", "-q", "HEAD"])).await?;
            anyhow::ensure!(symbolic.code == 0, "Clone HEAD cannot be inspected");
            let reference = std::str::from_utf8(&symbolic.stdout)?
                .strip_suffix('\n')
                .context("Invalid clone HEAD")?;
            let exists = process::run(
                &pinned_stage,
                &args(&["show-ref", "--exists", "--", reference]),
            )
            .await?;
            anyhow::ensure!(exists.code == 2, "Clone HEAD target is invalid");
        } else {
            for entry in fs::read_dir(&pinned_stage)? {
                anyhow::ensure!(
                    entry?.file_name() == ".git",
                    "Clone staging directory changed before checkout"
                );
            }
            let operation = crate::Operation::RendererCheckoutDirect {
                branch: String::new(),
                basis: String::new(),
                allow_file_protocol: false,
            };
            let output = crate::git_credentials::clone::pinned_checkout(
                crate::git_credentials::scope(&repository, &operation, async {
                    repository.ensure_account_basis(&basis).await?;
                    process::run_checkout(&pinned_stage, &args(&["checkout", "HEAD"])).await
                }),
            )
            .await?;
            anyhow::ensure!(output.code == 0, "Clone checkout failed");
        }
        repository.ensure_account_basis(&basis).await?;
        drop(_lock);
        crate::git_credentials::clone::verify_clone_account(&pinned_stage, url, chosen).await?;
        let origin =
            process::run(&pinned_stage, &args(&["remote", "get-url", "--", "origin"])).await?;
        anyhow::ensure!(
            origin.code == 0 && origin.stdout.strip_suffix(b"\n") == Some(url.as_bytes()),
            "Clone source changed during checkout"
        );
        verify_clone_identity(&stage, intent.device, intent.inode)?;
        let certificate_handle = container_handle.clone();
        let certificate = crate::cancellation::blocking(move || {
            let path =
                pinned_clone_directory(&certificate_handle, Path::new("/proc"))?.join("repository");
            clone_certificate(&path)
        })
        .await?;
        let phase_registry = registry.clone();
        let phase_intent = intent.clone();
        let phase_certificate = certificate.clone();
        crate::cancellation::blocking(move || {
            phase_registry.advance_clone_intent(
                &phase_intent,
                "checkout",
                "ready",
                Some(phase_certificate),
            )
        })
        .await?;
        intent.phase = "ready".into();
        intent.certificate = Some(certificate);
        let conflict_registry = registry.clone();
        let conflict_intent = intent.clone();
        crate::cancellation::blocking(move || {
            conflict_registry.ensure_uncontested_clone(&conflict_intent)
        })
        .await?;
        let publish_intent = intent.clone();
        let publish_registry = registry.clone();
        crate::cancellation::blocking(move || {
            publish_clone_intent(&publish_registry, &publish_intent)
        })
        .await?;
        let save_registry = registry.clone();
        let save_intent = intent.clone();
        let record = crate::cancellation::blocking(move || {
            save_registry.finish_clone_intent(&save_intent, false)
        })
        .await?;
        let mut repository = Repository::open_pinned(&pinned_stage).await?;
        anyhow::ensure!(
            repository.path() == destination,
            "Published clone destination changed; inspect it before retrying"
        );
        repository.path = destination.clone();
        repository.retained_clone_staging = Some(container.clone());
        let repository = repository.with_saved_record(registry.clone(), record.id);
        // A same-user hook can replace entries in this exposed container. Do
        // not unlink them based on a raceable ownership check; retain it for
        // explicit inspection even after publication succeeds.
        drop(stage_handle);
        drop(container_handle);
        Ok::<_, anyhow::Error>(repository)
    }
    .await;
    let broker_home = container.join("broker-home");
    work.map_err(|_| anyhow::anyhow!("Clone may have completed; inspect recovery record {}, staging directory {}, and broker HOME {} if present before retrying", intent.id, stage.display(), broker_home.display()))
}

/// Resume only a finished staged clone, rechecking its actor, origin and
/// directory identity. Earlier phases are intentionally not replayed.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) async fn recover_selected_clone_unavailable_implementation(
    registry: Registry,
    id: &str,
) -> Result<(SavedRepositoryRecord, PathBuf)> {
    use std::os::unix::fs::MetadataExt;
    let state = registry.read()?;
    let intent = state
        .clone_intents
        .iter()
        .find(|intent| intent.id == id)
        .cloned()
        .context("Clone recovery record not found")?;
    anyhow::ensure!(
        state
            .clone_intents
            .iter()
            .filter(|saved| saved.destination == intent.destination)
            .count()
            == 1,
        "Conflicting clone recovery records require manual inspection"
    );
    anyhow::ensure!(
        intent.phase == "ready",
        "Clone download or checkout was interrupted; inspect its staging directory before retrying"
    );
    let expected_parent = intent
        .parent_identity
        .context("Older clone recovery requires manual inspection")?;
    let parent = open_clone_parent(
        intent
            .destination
            .parent()
            .context("Invalid clone destination")?,
    )?;
    let metadata = parent.metadata()?;
    anyhow::ensure!(
        (metadata.dev(), metadata.ino()) == expected_parent,
        "Clone destination parent changed; inspect it before recovery"
    );
    let candidate = match fs::symlink_metadata(&intent.stage) {
        Ok(_) => &intent.stage,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => &intent.destination,
        Err(error) => return Err(error).context("Cannot inspect clone staging directory"),
    };
    let candidate_handle = open_clone_parent(candidate)?;
    let metadata = candidate_handle.metadata()?;
    anyhow::ensure!(
        (metadata.dev(), metadata.ino()) == (intent.device, intent.inode),
        "Clone recovery directory changed"
    );
    let pinned_candidate = pinned_clone_directory(&candidate_handle, Path::new("/proc"))?;
    let candidate_parent = open_clone_parent(
        candidate
            .parent()
            .context("Invalid clone recovery parent")?,
    )?;
    let certificate_name = candidate
        .file_name()
        .context("Invalid clone recovery name")?
        .to_owned();
    let certificate_intent = intent.clone();
    crate::cancellation::blocking(move || {
        let path =
            pinned_clone_directory(&candidate_parent, Path::new("/proc"))?.join(certificate_name);
        verify_clone_certificate(&path, &certificate_intent)
    })
    .await?;
    let repository = Repository::open_pinned(&pinned_candidate).await?;
    anyhow::ensure!(
        repository.path() == candidate,
        "Clone recovery path changed"
    );
    let origin = process::run(
        &pinned_candidate,
        &args(&["remote", "get-url", "--", "origin"]),
    )
    .await?;
    anyhow::ensure!(
        origin.code == 0 && origin.stdout.strip_suffix(b"\n") == Some(intent.url.as_bytes()),
        "Clone recovery source changed"
    );
    let crate::AccountAssignment::Assigned { host, login, id } = &intent.account.assignment else {
        bail!("Clone recovery account is invalid")
    };
    let account = crate::github_api::ChosenAccount {
        host,
        login,
        id: Some(*id),
    };
    crate::git_credentials::clone::verify_clone_account(&pinned_candidate, &intent.url, account)
        .await?;
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .context("Cannot inspect the user's home directory")?;
    let home = fs::canonicalize(home).context("Cannot inspect the user's home directory")?;
    ensure_clone_destination_outside_sensitive_home(&intent.destination, &home)?;
    let publish_intent = intent.clone();
    let publish_registry = registry.clone();
    crate::cancellation::blocking(move || publish_clone_intent(&publish_registry, &publish_intent)).await.map_err(|_| anyhow::anyhow!("Clone may have been published; inspect its destination and recovery record before retrying"))?;
    let save_registry = registry.clone();
    let save_intent = intent.clone();
    let record = crate::cancellation::blocking(move || save_registry.finish_clone_intent(&save_intent, false)).await.map_err(|_| anyhow::anyhow!("Clone may have been published; inspect its destination and recovery record before retrying"))?;
    // A recovered process no longer holds the original staging-container
    // descriptor. Leave its metadata for explicit inspection rather than
    // deleting files through a potentially replaced pathname.
    let retained = intent
        .stage
        .parent()
        .context("Invalid clone staging path")?
        .to_owned();
    Ok((record, retained))
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub async fn recover_selected_clone(registry: Registry, id: &str) -> Result<SavedRepositoryRecord> {
    recover_selected_clone_with_staging(registry, id)
        .await
        .map(|(record, _)| record)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub async fn recover_selected_clone_with_staging(
    registry: Registry,
    id: &str,
) -> Result<(SavedRepositoryRecord, PathBuf)> {
    recover_selected_clone_unavailable_implementation(registry, id).await
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub async fn recover_selected_clone(
    _registry: Registry,
    _id: &str,
) -> Result<SavedRepositoryRecord> {
    bail!("Selected-account clone recovery is unavailable on this platform")
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub async fn recover_selected_clone_with_staging(
    _registry: Registry,
    _id: &str,
) -> Result<(SavedRepositoryRecord, PathBuf)> {
    bail!("Selected-account clone recovery is unavailable on this platform")
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub async fn clone_repository_selected(
    registry: Registry,
    url: &str,
    path: &Path,
    options: CloneOptions,
    account: CloneAccount,
) -> Result<Repository> {
    clone_repository_selected_unavailable_implementation(registry, url, path, options, account)
        .await
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub async fn clone_repository_selected(
    _registry: Registry,
    _url: &str,
    _path: &Path,
    _options: CloneOptions,
    _account: CloneAccount,
) -> Result<Repository> {
    bail!("Selected-account clone is unavailable on this platform")
}

pub async fn clone_repository_with_options(
    url: &str,
    path: &Path,
    options: CloneOptions,
) -> Result<Repository> {
    if let Some(proxy) = &options.proxy {
        proxy.validate()?;
    }
    if let Some(allow_protocol) = &options.allow_protocol {
        anyhow::ensure!(
            allow_protocol.len() <= 4096
                && !allow_protocol
                    .chars()
                    .any(|character| character == '\0' || character.is_control()),
            "invalid Git protocol allowlist"
        );
    }
    if let Some(config_parameters) = &options.config_parameters {
        anyhow::ensure!(
            config_parameters.len() <= 256 * 1024 && !config_parameters.contains(' '),
            "invalid clone config parameters"
        );
    }
    if let Some(account) = &options.account {
        crate::StoredAccount {
            revision: 0,
            assignment: crate::AccountAssignment::Assigned {
                host: account.host.clone(),
                login: account.login.clone(),
                id: account.id,
            },
            association: None,
            source_remote: None,
        }
        .validate()?;
    }
    if url.is_empty()
        || url.starts_with('-')
        || url.contains(['\0', '\n', '\r'])
        || url.starts_with("ext::")
        || url.starts_with("ext.exe::")
    {
        bail!("invalid clone URL");
    }
    for value in [&options.branch, &options.default_branch]
        .into_iter()
        .flatten()
    {
        anyhow::ensure!(
            !value.is_empty()
                && value.len() <= 4096
                && !value.starts_with('-')
                && !value.chars().any(char::is_control),
            "invalid clone branch"
        );
    }
    let home = clone_home_directory().context("Cannot determine the user's home directory")?;
    #[cfg(windows)]
    let app_data = std::env::var_os("APPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    #[cfg(not(windows))]
    let app_data: Option<PathBuf> = None;
    ensure_ordinary_clone_destination(path, Some(&home), app_data.as_deref())?;
    // A complete clone of this URL already sitting at the destination (a
    // manual `git clone`, or a previous attempt whose post-clone steps
    // failed) is imported instead of failing on the non-empty folder. A
    // partial clone with a matching origin is repaired by fetching and
    // checking out; under a selected account the repair stays local
    // (checkout only) so its brokered credentials are never bypassed.
    if let Some(repository) = existing_clone_import(path, url, &options).await {
        return Ok(repository);
    }
    let destination = prepare_destination(path)?;
    // Check the resolved destination again after creating missing parents. Git
    // still owns the final operation and independent writers can race it.
    ensure_ordinary_clone_destination(&destination, Some(&home), app_data.as_deref())?;
    let parent = destination
        .parent()
        .context("repository needs a parent directory")?;
    let mut command = args(&[
        "-c",
        "protocol.ext.allow=never",
        "-c",
        "protocol.ext.exe.allow=never",
    ]);
    if let Some(default_branch) = &options.default_branch {
        command.extend(args(&[
            "-c",
            &format!("init.defaultBranch={default_branch}"),
        ]));
    }
    command.push("clone".into());
    if options.report_progress {
        command.push("--progress".into());
    }
    if options.recursive {
        command.push("--recursive".into());
    }
    if let Some(branch) = &options.branch {
        command.push(format!("--branch={branch}").into());
    }
    command.extend(args(&["--", url]));
    command.push(destination.as_os_str().to_owned());
    // A connection that is blackholed partway (SYN dropped, route flap)
    // fails the first attempt while a fresh connection usually succeeds;
    // GitHub connection errors are transient per-flow on such networks.
    // Retry exactly once, and only when the failed attempt left nothing
    // behind but the partial clone Git itself created (a lone `.git`
    // directory): anything else may contain the caller's files and is
    // never deleted to make room for a retry.
    let mut attempt = 0;
    let output = loop {
        attempt += 1;
        let result = match &options.account {
            Some(account) => {
                #[cfg(unix)]
                {
                    crate::git_credentials::clone::clone_with_account(
                        parent,
                        url,
                        &command,
                        account,
                        options.default_branch.as_deref(),
                        options.report_progress,
                        options.proxy.as_ref(),
                    )
                    .await
                }
                #[cfg(not(unix))]
                {
                    let _ = account;
                    bail!("Selected-account clone is unavailable on this platform")
                }
            }
            None => {
                process::run_clone_with_transport(
                    parent,
                    &command,
                    options.report_progress,
                    options.proxy.as_ref(),
                    options.allow_protocol.as_deref(),
                    options.config_parameters.as_deref(),
                )
                .await
            }
        };
        let retryable = match &result {
            Ok(output) => output.code != 0 && clone_failure_is_retryable(output),
            Err(error) => error.to_string().contains("Clone stalled"),
        };
        if retryable && attempt == 1 && clear_partial_clone(&destination) {
            continue;
        }
        break result?;
    };
    if output.code != 0 {
        bail!("{}", clone_failure_message(&output));
    }
    Repository::open(&destination).await.map_err(|_| {
        anyhow::anyhow!("Clone completed, but its repository could not be opened; inspect the destination before retrying")
    })
}

fn clone_home_directory() -> Option<PathBuf> {
    #[cfg(windows)]
    let configured = std::env::var_os("USERPROFILE");
    #[cfg(not(windows))]
    let configured = std::env::var_os("HOME");
    configured
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            #[allow(deprecated)]
            std::env::home_dir()
        })
}

/// Resolve existing links while preserving the names of missing descendants.
pub(super) fn canonical_clone_candidate(path: &Path) -> Result<PathBuf> {
    Ok(resolve_clone_candidate(path)?.0)
}

/// Also retain missing paths traversed before `..`: `create_dir_all` can
/// create these even when they are not part of the final destination.
fn resolve_clone_candidate(path: &Path) -> Result<(PathBuf, Vec<PathBuf>)> {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut resolved = PathBuf::new();
    let mut traversed_missing = Vec::new();
    for component in absolute.components() {
        match component {
            std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                resolved.push(component.as_os_str());
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !resolved.exists() {
                    traversed_missing.push(resolved.clone());
                }
                if !resolved.pop() {
                    anyhow::ensure!(resolved.has_root(), "Cannot resolve clone path parent");
                }
            }
            std::path::Component::Normal(name) => {
                let candidate = resolved.join(name);
                match fs::canonicalize(&candidate) {
                    Ok(path) => resolved = crate::repository_discovery::display_canonical(path),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        resolved.push(name);
                    }
                    Err(error) => return Err(error).context("Cannot inspect clone destination"),
                }
            }
        }
    }
    Ok((resolved, traversed_missing))
}

/// Preserve aliases at every resolvable ancestor as well as the final target.
/// This catches a differently-cased sensitive name that is itself a symlink.
fn clone_candidate_aliases(path: &Path) -> Result<Vec<PathBuf>> {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()?.join(path)
    };
    let (destination, traversed_missing) = resolve_clone_candidate(&absolute)?;
    let mut candidates = vec![destination];
    candidates.extend(traversed_missing);
    for ancestor in absolute.ancestors() {
        if let Ok(resolved) = fs::canonicalize(ancestor) {
            let suffix = absolute.strip_prefix(ancestor)?;
            let candidate = crate::repository_discovery::normalize(
                &crate::repository_discovery::display_canonical(resolved).join(suffix),
            );
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
    }
    Ok(candidates)
}

fn clone_path_starts_with(path: &Path, base: &Path) -> bool {
    // The existing renderer compares lowercased paths on every platform.
    // Preserve byte-exact comparison when an OS path is not valid Unicode.
    let mut components = path.components();
    base.components().all(|base| {
        components.next().is_some_and(|part| {
            match (part.as_os_str().to_str(), base.as_os_str().to_str()) {
                (Some(part), Some(base)) => part.to_lowercase() == base.to_lowercase(),
                _ => part.as_os_str() == base.as_os_str(),
            }
        })
    })
}

/// Reject the same sensitive destinations as the original renderer, including
/// existing aliases of those directories. No directories are created here.
pub(super) fn ensure_ordinary_clone_destination(
    path: &Path,
    home: Option<&Path>,
    app_data: Option<&Path>,
) -> Result<()> {
    let destinations = clone_candidate_aliases(path)?;
    if let Some(home) = home {
        let home = canonical_clone_candidate(home)?;
        for destination in &destinations {
            anyhow::ensure!(
                !(clone_path_starts_with(destination, &home)
                    && clone_path_starts_with(&home, destination)),
                "Clone destination targets a sensitive system location"
            );
        }
        for name in [".ssh", ".gnupg", ".config", ".gitconfig"] {
            let protected = home.join(name);
            // An inaccessible protected target should not prevent cloning to
            // an unrelated directory; still reject its lexical path.
            let resolved = canonical_clone_candidate(&protected).ok();
            for destination in &destinations {
                anyhow::ensure!(
                    !clone_path_starts_with(destination, &protected)
                        && !resolved
                            .as_ref()
                            .is_some_and(|resolved| clone_path_starts_with(destination, resolved)),
                    "Clone destination targets a sensitive system location"
                );
            }
        }
    }
    if let Some(app_data) = app_data {
        let app_data = canonical_clone_candidate(app_data)?;
        for destination in &destinations {
            anyhow::ensure!(
                !clone_path_starts_with(destination, &app_data),
                "Clone destination targets a sensitive system location"
            );
        }
    }
    Ok(())
}

/// Clone output may contain raw URLs (including credentials added by a Git
/// rewrite) or remote-controlled text. Only fixed descriptions cross the API.
/// Connection-level clone failures that a fresh attempt can plausibly
/// succeed past (dropped SYN, route flap, remote disconnect). Auth,
/// not-found, and configuration failures are deterministic: retrying
/// them would only waste the attempt budget.
pub(crate) fn clone_failure_is_retryable(output: &process::RawOutput) -> bool {
    matches!(
        crate::fetch_error::classify(&output.stderr, &output.stdout, None),
        Some(
            "host_connect_timeout"
                | "host_down"
                | "host_resolution_failed"
                | "remote_disconnection"
        )
    )
}

/// Remove a destination consisting solely of the `.git` directory a
/// failed clone attempt created, so the retry starts from the absent
/// state `prepare_destination` accepts. Returns false (and removes
/// nothing) when the destination holds anything else. A destination
/// Git already cleaned up counts as clear.
pub(crate) fn clear_partial_clone(destination: &Path) -> bool {
    let Ok(mut entries) = std::fs::read_dir(destination) else {
        return !destination.exists();
    };
    let Some(first) = entries.next() else {
        return true;
    };
    let Ok(first) = first else { return false };
    if first.file_name() != ".git" || entries.next().is_some() {
        return false;
    }
    std::fs::remove_dir_all(destination).is_ok()
}

pub(crate) fn clone_failure_message(output: &process::RawOutput) -> &'static str {
    match crate::fetch_error::classify(&output.stderr, &output.stdout, None) {
        Some(
            "https_authentication_failed"
            | "ssh_authentication_failed"
            | "ssh_permission_denied"
            | "ssh_key_unverified",
        ) => "Clone authentication failed. Check your credentials and access to the repository.",
        Some("host_resolution_failed" | "host_down" | "host_connect_timeout") => {
            "The remote host could not be reached. Check your connection and remote URL."
        }
        Some("remote_disconnection") => {
            "The remote disconnected during clone. Check your connection and try again."
        }
        Some(
            "https_repository_not_found"
            | "ssh_repository_not_found"
            | "remote_repository_unavailable",
        ) => {
            "The remote repository could not be accessed. Check that it exists and that you have access."
        }
        Some("bad_config_value") => "Clone failed because a Git configuration value is invalid.",
        _ if String::from_utf8_lossy(&output.stderr).lines().any(|line| {
            line.starts_with("fatal: repository '") && line.ends_with("' does not exist")
        }) =>
        {
            "The remote repository could not be accessed. Check that it exists and that you have access."
        }
        _ => "Clone failed. Check the remote and destination before retrying.",
    }
}

async fn existing_git_text(path: &Path, arguments: &[&str]) -> Option<String> {
    let output = process::run(path, &args(arguments)).await.ok()?;
    if output.code != 0 {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Import a destination that already holds this repository, or repair a
/// partial clone of it. Returns `None` whenever the destination is not a
/// repository for `url`, leaving the ordinary destination checks (and
/// their errors) untouched.
async fn existing_clone_import(
    path: &Path,
    url: &str,
    options: &CloneOptions,
) -> Option<Repository> {
    let candidate = canonical_clone_candidate(path).ok()?;
    if !candidate.is_dir() {
        return None;
    }
    if crate::destination_is_clone_of(&candidate, url)
        .await
        .unwrap_or(false)
    {
        return Repository::open(&candidate).await.ok();
    }
    let repository = Repository::open(&candidate).await.ok()?;
    if repository.path() != candidate {
        return None;
    }
    match existing_git_text(&candidate, &["config", "--get", "remote.origin.url"]).await {
        Some(origin) if !crate::paths::clone_urls_match(url, &origin) => return None,
        Some(_) => {}
        None => {
            let added = process::run_git(
                &candidate,
                &args(&["remote", "add", "origin", url]),
                None,
                None,
            )
            .await
            .ok()?;
            if added.code != 0 {
                return None;
            }
        }
    }
    if existing_git_text(&candidate, &["rev-parse", "--verify", "-q", "HEAD"])
        .await
        .is_some()
    {
        // A checked-out repository whose origin does not match (handled
        // above) or that failed the completeness check for another
        // reason is not rewritten behind the caller's back.
        return None;
    }
    // Repair is fetch + checkout work. Fetching with a selected account
    // would bypass its credential broker, so account clones only repair
    // when the objects are already on disk and checkout stays local.
    if options.account.is_none() {
        let fetched = process::run_git(
            &candidate,
            &args(&["fetch", "--prune", "origin"]),
            None,
            None,
        )
        .await
        .ok()?;
        if fetched.code != 0 {
            return None;
        }
    }
    let branch = match &options.branch {
        Some(branch) => Some(branch.clone()),
        None => existing_git_text(
            &candidate,
            &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
        )
        .await
        .map(|name| name.strip_prefix("origin/").unwrap_or(&name).to_owned()),
    };
    let checked_out = match &branch {
        Some(branch) => process::run_git(
            &candidate,
            &args(&["checkout", "-f", "-B", branch, &format!("origin/{branch}")]),
            None,
            None,
        )
        .await
        .ok()?,
        None => process::run_git(
            &candidate,
            &args(&["checkout", "-f", "FETCH_HEAD"]),
            None,
            None,
        )
        .await
        .ok()?,
    };
    if checked_out.code != 0 {
        return None;
    }
    existing_git_text(&candidate, &["rev-parse", "--verify", "-q", "HEAD"])
        .await
        .as_ref()?;
    Repository::open(&candidate).await.ok()
}

pub(super) fn prepare_destination(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    if absolute.exists() && (!absolute.is_dir() || fs::read_dir(&absolute)?.next().is_some()) {
        bail!("destination must be absent or an empty directory");
    }
    let parent = absolute
        .parent()
        .context("destination needs a parent directory")?;
    fs::create_dir_all(parent)?;
    let name = absolute
        .file_name()
        .context("destination needs a directory name")?;
    Ok(crate::display_canonical(parent.canonicalize()?).join(name))
}

/// Keep native configuration independent of the legacy shell and available without HOME on Windows.
pub(super) fn config_directory(
    mut env: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<PathBuf> {
    let mut nonempty = |key: &str| env(key).filter(|value| !value.is_empty());
    let base = match nonempty("XDG_CONFIG_HOME") {
        Some(path) => PathBuf::from(path),
        None => {
            #[cfg(target_os = "windows")]
            {
                PathBuf::from(
                    nonempty("LOCALAPPDATA")
                        .context("LOCALAPPDATA is not set; provide --config")?,
                )
            }
            #[cfg(not(target_os = "windows"))]
            {
                let home =
                    PathBuf::from(nonempty("HOME").context("HOME is not set; provide --config")?);
                #[cfg(target_os = "macos")]
                {
                    home.join("Library/Application Support")
                }
                #[cfg(not(target_os = "macos"))]
                {
                    home.join(".config")
                }
            }
        }
    };
    if !base.is_absolute() {
        bail!("configuration directory must be absolute; provide --config");
    }
    Ok(base)
}
