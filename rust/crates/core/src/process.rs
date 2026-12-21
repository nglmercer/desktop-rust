use crate::CommandOutput;
use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{ffi::OsString, path::Path, time::Duration};
use tokio::process::Command;

mod execution;

pub(crate) use execution::ProcessGroup;
use execution::{
    LiveOutput, OutputSlice, activity_now_millis, run_command, run_command_inner,
    run_command_inner_with_timeout,
};
#[cfg(test)]
use execution::{read_bounded, read_clone_output};

pub struct RawOutput {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl RawOutput {
    /// Match the legacy Git error classification while keeping other failures distinct.
    pub(crate) fn bad_revision(&self) -> bool {
        self.code != 0
            && self
                .stderr
                .split(|byte| *byte == b'\n')
                .any(|line| line.starts_with(b"fatal: bad revision '") && line.ends_with(b"'"))
    }

    pub fn text(self) -> CommandOutput {
        CommandOutput {
            code: self.code,
            stdout: String::from_utf8_lossy(&self.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&self.stderr).into_owned(),
        }
    }
}

pub async fn run(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    run_git(path, args, None, None).await
}

/// Stop a blob producer as soon as its output exceeds the preview budget.
pub(crate) async fn run_resolution_blob(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    run_command_inner(
        path,
        git_native_paths(None),
        args,
        None,
        crate::comparison_snapshots::MAX_BYTES as u64,
        None,
        Some(OutputSlice::BoundedBlob),
        None,
        None,
    )
    .await
}

/// Apply Desktop's clone transport policy after URL rewrites, including when
/// an inherited allowlist would otherwise override Git's protocol settings.
#[cfg(any(test, not(any(target_os = "linux", target_os = "android"))))]
pub(crate) async fn run_clone(
    path: &Path,
    args: &[OsString],
    report_progress: bool,
) -> Result<RawOutput> {
    run_clone_inner(path, args, report_progress, &[], None, None, None).await
}

/// Run clone with explicitly reviewed proxy and protocol environment values.
pub(crate) async fn run_clone_with_transport(
    path: &Path,
    args: &[OsString],
    report_progress: bool,
    proxy: Option<&crate::RendererProxy>,
    allow_protocol: Option<&str>,
    config_parameters: Option<&str>,
) -> Result<RawOutput> {
    run_clone_inner(
        path,
        args,
        report_progress,
        &[],
        proxy,
        allow_protocol,
        config_parameters,
    )
    .await
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) async fn run_clone_with_inherited_fd(
    path: &Path,
    args: &[OsString],
    report_progress: bool,
    handle: &std::fs::File,
    home: Option<&std::fs::File>,
) -> Result<RawOutput> {
    use std::os::fd::AsRawFd;
    let mut descriptors = vec![handle.as_raw_fd()];
    if let Some(home) = home {
        descriptors.push(home.as_raw_fd());
    }
    anyhow::ensure!(
        descriptors.iter().all(|fd| *fd >= 3),
        "Clone directory descriptor overlaps a standard stream"
    );
    run_clone_inner(path, args, report_progress, &descriptors, None, None, None).await
}

async fn run_clone_inner(
    path: &Path,
    args: &[OsString],
    report_progress: bool,
    inherited_fds: &[i32],
    proxy: Option<&crate::RendererProxy>,
    allow_protocol: Option<&str>,
    config_parameters: Option<&str>,
) -> Result<RawOutput> {
    let mut command = git_native_paths(None);
    if let Some(proxy) = proxy {
        if let Some(value) = &proxy.http {
            command.env("http_proxy", value);
        }
        if let Some(value) = &proxy.https {
            command.env("https_proxy", value);
        }
    }
    #[cfg(unix)]
    if !inherited_fds.is_empty() {
        #[cfg(test)]
        {
            let fd = inherited_fds[0];
            let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
            if unsafe { libc::fstat(fd, metadata.as_mut_ptr()) } != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let metadata = unsafe { metadata.assume_init() };
            command
                .env("DESKTOP_TEST_CLONE_CHILD_FD", fd.to_string())
                .env(
                    "DESKTOP_TEST_CLONE_CHILD_IDENTITY",
                    format!("{}:{}", metadata.st_dev, metadata.st_ino),
                );
            if let Some(home_fd) = inherited_fds.get(1) {
                let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
                if unsafe { libc::fstat(*home_fd, metadata.as_mut_ptr()) } != 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
                let metadata = unsafe { metadata.assume_init() };
                command.env(
                    "DESKTOP_TEST_CLONE_HOME_IDENTITY",
                    format!("{}:{}", metadata.st_dev, metadata.st_ino),
                );
            }
        }
        // This runs after fork, so clearing CLOEXEC changes only the child's
        // descriptor table. The parent descriptor remains private.
        let descriptors = inherited_fds.to_vec();
        unsafe {
            command.pre_exec(move || {
                for fd in &descriptors {
                    let flags = libc::fcntl(*fd, libc::F_GETFD);
                    if flags < 0 || libc::fcntl(*fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
    }
    #[cfg(not(unix))]
    let _ = inherited_fds;
    // Fixed diagnostics allow safe classification without forwarding Git's
    // potentially credential-bearing error output to the caller.
    command
        .env("LC_ALL", "C")
        .env("TERM", "dumb")
        .env("GIT_CLONE_PROTECTION_ACTIVE", "false");
    if crate::git_credentials::clone::active() {
        command.env("GIT_ALLOW_PROTOCOL", "https");
    } else {
        for variable in [
            "DESKTOP_PORT",
            "DESKTOP_TRAMPOLINE_TOKEN",
            "GIT_ASKPASS",
            "GIT_USER_AGENT",
            "SSH_ASKPASS",
            "SSH_ASKPASS_REQUIRE",
            "DISPLAY",
            "GIT_SSH_COMMAND",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG",
            crate::askpass::BROKER_ENV,
            crate::askpass::CAPABILITY_ENV,
        ] {
            command.env_remove(variable);
        }
        command.env("GIT_CONFIG_COUNT", "0");
    }
    // SSH askpass plumbing: passphrase and host-key prompts are answered
    // interactively through the owning renderer request. When no renderer
    // channel exists (non-interactive contexts) no plumbing is installed and
    // ssh authentication fails exactly as before.
    let askpass = crate::askpass::Askpass::start().await.ok().flatten();
    if let Some(askpass) = &askpass {
        for (key, value) in askpass.env() {
            command.env(key, value);
        }
    }
    // Renderer-supplied configuration applies after the scrub so it survives
    // in every credential arrangement. The renderer is input-validated and
    // the values merge additively with any broker configuration.
    {
        if let Some(parameters) = config_parameters {
            if parameters.is_empty() {
                command.env_remove("GIT_CONFIG_PARAMETERS");
            } else {
                command.env("GIT_CONFIG_PARAMETERS", parameters);
            }
        }
    }
    if crate::git_credentials::clone::active() {
        command.env("GIT_ALLOW_PROTOCOL", "https");
    } else if let Some(value) = allow_protocol {
        let filtered = value
            .split(':')
            .filter(|protocol| {
                !protocol.eq_ignore_ascii_case("ext") && !protocol.eq_ignore_ascii_case("ext.exe")
            })
            .collect::<Vec<_>>()
            .join(":");
        command.env("GIT_ALLOW_PROTOCOL", filtered);
    } else {
        command.env_remove("GIT_ALLOW_PROTOCOL");
    }
    let sender = report_progress.then(crate::hook_progress::sender).flatten();
    let emit_clone_progress = sender.is_some();
    let (sender, request_id) = sender.unwrap_or_else(|| {
        let (sender, _receiver) = tokio::sync::mpsc::channel(1);
        (sender, 0)
    });
    // Clone always uses draining capture, even if no progress receiver exists.
    let live = Some(LiveOutput {
        sender,
        request_id,
        checkpoint: None,
        clone_progress: true,
        emit_clone_progress,
        extra_redactions: Vec::new(),
        activity: Some(std::sync::Arc::new(std::sync::atomic::AtomicU64::new(
            activity_now_millis(),
        ))),
    });
    // Bound stalls at the transport layer (low-speed abort for transfers
    // that crawl; connect timeout where the Git/curl stack honors it).
    // The stall watchdog in the command runner bounds the case neither
    // covers — a SYN blackholed before any output — and the process
    // deadline matches the renderer's one-hour clone budget instead of
    // the 120-second plumbing backstop.
    command.args([
        "-c",
        "http.connectTimeout=20",
        "-c",
        "http.lowSpeedLimit=1024",
        "-c",
        "http.lowSpeedTime=30",
    ]);
    run_command_inner_with_timeout(
        path,
        command,
        args,
        None,
        2 * 1024 * 1024,
        None,
        None,
        None,
        live,
        Duration::from_secs(3600),
    )
    .await
}

pub(crate) async fn repository_discovery(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    let mut command = git_command(None);
    command.env("LC_ALL", "C");
    run_command(path, command, args, None, 2 * 1024 * 1024, None).await
}

pub(crate) async fn configuration(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    crate::git_credentials::native_configuration(run(path, args)).await
}

pub async fn run_git(
    path: &Path,
    args: &[OsString],
    input: Option<Vec<u8>>,
    index: Option<&Path>,
) -> Result<RawOutput> {
    let command = git_command(index);
    run_command(path, command, args, input, 2 * 1024 * 1024, None).await
}

/// Run Git with an explicit typed environment overlay. `None` values remove
/// inherited variables; this is required by private assisted-commit probes.
pub(crate) async fn run_git_with_environment(
    path: &Path,
    args: &[OsString],
    input: Option<Vec<u8>>,
    index: Option<&Path>,
    environment: &std::collections::BTreeMap<String, Option<String>>,
) -> Result<RawOutput> {
    run_git_with_environment_limit(path, args, input, index, environment, 2 * 1024 * 1024).await
}

/// Run Git with a typed environment and an operation-specific output bound.
pub(crate) async fn run_git_with_environment_limit(
    path: &Path,
    args: &[OsString],
    input: Option<Vec<u8>>,
    index: Option<&Path>,
    environment: &std::collections::BTreeMap<String, Option<String>>,
    output_limit: u64,
) -> Result<RawOutput> {
    let mut command = git_command(index);
    apply_environment(&mut command, environment)?;
    run_command(path, command, args, input, output_limit, None).await
}

pub(crate) fn apply_environment(
    command: &mut Command,
    environment: &std::collections::BTreeMap<String, Option<String>>,
) -> Result<()> {
    anyhow::ensure!(environment.len() <= 256, "Git environment is too large");
    let mut size = 0usize;
    for (key, value) in environment {
        anyhow::ensure!(
            !key.is_empty() && !key.contains(['=', '\0']) && key.len() <= 1024,
            "invalid Git environment key"
        );
        size = size.saturating_add(key.len());
        match value {
            Some(value) => {
                anyhow::ensure!(!value.contains('\0'), "Git environment contains NUL");
                size = size.saturating_add(value.len());
                anyhow::ensure!(size <= 256 * 1024, "Git environment is too large");
                command.env(key, value);
            }
            None => {
                command.env_remove(key);
            }
        }
    }
    Ok(())
}

pub(crate) async fn run_without_git_config_with_environment_input(
    path: &Path,
    args: &[OsString],
    input: Option<Vec<u8>>,
    environment: &std::collections::BTreeMap<String, Option<String>>,
) -> Result<RawOutput> {
    let mut command = git_base_without_color(None);
    apply_environment(&mut command, environment)?;
    command.env_remove("GIT_CONFIG");
    crate::git_credentials::native_configuration(run_command(
        path,
        command,
        args,
        input,
        16 * 1024 * 1024,
        None,
    ))
    .await
}

pub(crate) async fn run_without_git_config_with_environment(
    path: &Path,
    args: &[OsString],
    environment: &std::collections::BTreeMap<String, Option<String>>,
) -> Result<RawOutput> {
    run_without_git_config_with_environment_input(path, args, None, environment).await
}

pub(crate) async fn run_without_git_config(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    run_without_git_config_with_environment(path, args, &Default::default()).await
}

/// Status lists can be much larger than ordinary command responses. Keep a
/// separate bound so a large worktree does not weaken limits for other Git
/// operations or trigger the legacy status fallback.
pub(crate) async fn run_status(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    run_command(path, git_command(None), args, None, 16 * 1024 * 1024, None).await
}

/// Capture a bounded comparison snapshot. The snapshot reservation limits
/// concurrent callers before this allocation starts.
pub(crate) async fn run_comparison_snapshot(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    // Retain at most the render limit plus one byte, but drain the pipe so
    // Git can finish and report its real exit status.
    run_command_inner(
        path,
        git_command(None),
        args,
        None,
        crate::comparison_snapshots::MAX_BYTES as u64 + 1,
        None,
        Some(OutputSlice::PrefixAndDrain),
        None,
        None,
    )
    .await
}

/// Bound staged patch output while draining the Git process to completion.
pub(crate) async fn run_staged_patch(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    run_command_inner(
        path,
        git_command(None),
        args,
        None,
        10 * 1024 * 1024 + 1,
        None,
        Some(OutputSlice::PrefixAndDrain),
        None,
        None,
    )
    .await
}

/// Inspect an index using an isolated, temporary Git directory. Never inherit
/// repository or configuration overrides that could redirect the probe or run
/// a configured fsmonitor command.
pub(crate) async fn inspect_saved_index(
    worktree: &Path,
    git_directory: &Path,
    index: &Path,
) -> Result<RawOutput> {
    let mut command = git_command(Some(index));
    command
        .env("GIT_DIR", git_directory)
        .env("GIT_COMMON_DIR", git_directory)
        .env("GIT_WORK_TREE", worktree)
        .env("GIT_CONFIG_GLOBAL", git_directory.join("empty-config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_COUNT", "0")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env_remove("GIT_CONFIG_SYSTEM")
        .env_remove("GIT_CONFIG")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env("GIT_NO_LAZY_FETCH", "1");
    run_command(
        worktree,
        command,
        &crate::args(&[
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "--sparse",
            "--stage",
            "-z",
        ]),
        None,
        2 * 1024 * 1024,
        None,
    )
    .await
}

/// Capture at most `limit` bytes from a known blob. Closing stdout after the
/// prefix can make Git exit with SIGPIPE, so the caller must verify the blob
/// beforehand and interpret the exit status together with the expected size.
pub(crate) async fn blob_range(
    path: &Path,
    oid: &str,
    offset: u64,
    limit: u64,
) -> Result<RawOutput> {
    run_command_inner(
        path,
        git_command(None),
        &crate::args(&["cat-file", "blob", oid]),
        None,
        limit,
        None,
        Some(OutputSlice::Range(offset)),
        None,
        None,
    )
    .await
}

/// Parse supplied config bytes without discovering a repository or loading user configuration.
#[cfg(unix)]
pub(crate) async fn parse_git_config(bytes: Vec<u8>) -> Result<RawOutput> {
    let mut command = Command::new("git");
    command
        .env("GIT_DIR", "/dev/null")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_COUNT", "0")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_CONFIG")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env("GIT_TERMINAL_PROMPT", "0");
    run_command(
        &std::env::temp_dir(),
        command,
        &crate::args(&["config", "--file", "-", "--no-includes", "--null", "--list"]),
        Some(bytes),
        2 * 1024 * 1024,
        None,
    )
    .await
}
#[cfg(not(unix))]
pub(crate) async fn parse_git_config(_: Vec<u8>) -> Result<RawOutput> {
    anyhow::bail!("Git configuration cannot be verified on this platform")
}

/// Typed commits contain message options, never pathspec operands. Do not leak
/// our direct-file literal mode into user hooks or Git LFS post-commit hooks.
pub async fn run_commit(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    run_command(
        path,
        git_native_paths(None),
        args,
        None,
        2 * 1024 * 1024,
        None,
    )
    .await
}

/// Run an assisted commit inside its private object view, streaming bounded
/// terminal output and native hook progress to the owning request.
pub(crate) async fn run_assisted_private_commit(
    path: &Path,
    args: &[OsString],
    input: Vec<u8>,
    environment: &std::collections::BTreeMap<String, Option<String>>,
    checkpoint: &str,
    #[cfg(unix)] mut proxy: Option<crate::hook_proxy::HookProxy>,
) -> Result<RawOutput> {
    let mut command = git_native_paths(None);
    apply_environment(&mut command, environment)?;
    command.env_remove("PROCESS_PROXY_PORT");
    command.env_remove("PROCESS_PROXY_TOKEN");
    #[cfg(unix)]
    let trace = if std::env::var_os("GIT_TRACE2_EVENT").is_none() {
        if let Some((sender, request_id)) = crate::hook_progress::sender() {
            let mut probe = git_native_paths(None);
            apply_environment(&mut probe, environment)?;
            let configured = run_command(
                path,
                probe,
                &crate::args(&["config", "--get", "trace2.eventTarget"]),
                None,
                65536,
                None,
            )
            .await;
            if configured.is_ok_and(|output| output.code == 1) {
                crate::hook_trace::Trace::start_temporary(checkpoint, sender, request_id).ok()
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    #[cfg(unix)]
    if let Some(trace) = &trace {
        command.env("GIT_TRACE2_EVENT", trace.path());
    }
    #[cfg(unix)]
    let proxy_args = if let Some(proxy) = &proxy {
        match environment.get("GIT_CONFIG_PARAMETERS") {
            Some(Some(parameters)) => {
                command
                    .env("DESKTOP_RS_GIT_BASE_PARAMETERS_PRESENT", "1")
                    .env("DESKTOP_RS_GIT_BASE_PARAMETERS", parameters);
            }
            Some(None) => {
                command
                    .env("DESKTOP_RS_GIT_BASE_PARAMETERS_PRESENT", "0")
                    .env_remove("DESKTOP_RS_GIT_BASE_PARAMETERS");
            }
            None => {}
        };
        let mut proxied = proxy.configuration();
        proxied.extend_from_slice(args);
        Some(proxied)
    } else {
        None
    };
    #[cfg(unix)]
    let args = proxy_args.as_deref().unwrap_or(args);
    let live = crate::hook_progress::sender().map(|(sender, request_id)| LiveOutput {
        sender,
        request_id,
        checkpoint: Some(checkpoint.to_owned()),
        clone_progress: false,
        emit_clone_progress: false,
        extra_redactions: Vec::new(),
        activity: None,
    });
    let work = Box::pin(run_command_inner(
        path,
        command,
        args,
        Some(input),
        2 * 1024 * 1024,
        None,
        None,
        None,
        live,
    ));
    #[cfg(unix)]
    let result = if let Some(proxy) = proxy.as_mut() {
        let decisions = async {
            loop {
                proxy.decide().await?;
            }
        };
        tokio::select! {
            result = work => result,
            error = decisions => error,
        }
    } else {
        work.await
    };
    #[cfg(not(unix))]
    let result = work.await;
    #[cfg(unix)]
    if let Some(trace) = trace {
        trace.finish().await;
    }
    result
}

/// Run a commit against a private index while preserving Git's normal hook
/// pathspec environment. The caller owns index/ref reconciliation and must
/// not treat a successful process exit as proof that publication is durable.
pub(crate) async fn run_commit_with_index(
    path: &Path,
    args: &[OsString],
    input: Vec<u8>,
    index: &Path,
    checkpoint: Option<&str>,
    #[cfg(unix)] mut proxy: Option<crate::hook_proxy::HookProxy>,
) -> Result<RawOutput> {
    #[cfg(unix)]
    let mut command = git_native_paths(Some(index));
    #[cfg(not(unix))]
    let command = git_native_paths(Some(index));
    #[cfg(unix)]
    let trace_target_unset = if std::env::var_os("GIT_TRACE2_EVENT").is_none()
        && crate::hook_progress::sender().is_some()
    {
        matches!(run(path, &crate::args(&["config", "--get", "trace2.eventTarget"])).await, Ok(output) if output.code == 1)
    } else {
        false
    };
    #[cfg(unix)]
    let trace = if trace_target_unset {
        match (crate::hook_progress::sender(), checkpoint, index.parent()) {
            (Some((sender, request_id)), Some(id), Some(directory)) => {
                crate::hook_trace::Trace::start(directory, id, sender, request_id).ok()
            }
            _ => None,
        }
    } else {
        None
    };
    #[cfg(unix)]
    if let Some(trace) = &trace {
        command.env("GIT_TRACE2_EVENT", trace.path());
    }
    let live =
        crate::hook_progress::sender()
            .zip(checkpoint)
            .map(|((sender, request_id), checkpoint)| LiveOutput {
                sender,
                request_id,
                checkpoint: Some(checkpoint.to_owned()),
                clone_progress: false,
                emit_clone_progress: false,
                extra_redactions: Vec::new(),
                activity: None,
            });
    #[cfg(unix)]
    let proxy_args = proxy.as_ref().map(|proxy| {
        let mut proxied = proxy.configuration();
        proxied.extend_from_slice(args);
        proxied
    });
    #[cfg(unix)]
    let args = proxy_args.as_deref().unwrap_or(args);
    let work = Box::pin(run_command_inner(
        path,
        command,
        args,
        Some(input),
        2 * 1024 * 1024,
        None,
        None,
        None,
        live,
    ));
    #[cfg(unix)]
    let result = if let Some(proxy) = proxy.as_mut() {
        let decisions = async {
            loop {
                proxy.decide().await?;
            }
        };
        tokio::select! {
            result = work => result,
            error = decisions => error,
        }
    } else {
        work.await
    };
    #[cfg(not(unix))]
    let result = work.await;
    #[cfg(unix)]
    if let Some(trace) = trace {
        trace.finish().await;
    }
    result
}

/// Remote management uses names, not pathspecs; do not pass a literal-path
/// override to any Git hook spawned by the operation.
pub(crate) async fn run_remote(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    run_command(
        path,
        git_native_paths(None),
        args,
        None,
        2 * 1024 * 1024,
        None,
    )
    .await
}

/// `update-index --stdin -z` reads literal paths, so filters should inherit
/// Git's normal pathspec environment rather than the direct-file override.
pub(crate) async fn update_index(
    path: &Path,
    args: &[OsString],
    input: Vec<u8>,
) -> Result<RawOutput> {
    run_command(
        path,
        git_native_paths(None),
        args,
        Some(input),
        2 * 1024 * 1024,
        None,
    )
    .await
}

/// Inspect only existing objects; a partial clone must not fetch implicitly.
pub async fn local_commit_available(path: &Path, oid: &str) -> Result<bool> {
    let mut command = git_command(None);
    command.env("GIT_NO_LAZY_FETCH", "1");
    let output = run_command(
        path,
        command,
        &crate::args(&["cat-file", "-e", &format!("{oid}^{{commit}}")]),
        None,
        2 * 1024 * 1024,
        None,
    )
    .await?;
    Ok(output.code == 0)
}

/// Stash commands own their native pathspecs and may invoke LFS internally.
pub async fn run_stash(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    run_command(
        path,
        git_native_paths(None),
        args,
        None,
        2 * 1024 * 1024,
        None,
    )
    .await
}

/// Run a destructive repository operation without inherited Git directory overrides.
fn bound_git_command() -> Command {
    let mut command = git_native_paths(None);
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_SHALLOW_FILE",
    ] {
        command.env_remove(variable);
    }
    command.env("LC_ALL", "C");
    command
}

pub(crate) async fn run_bound_checkout(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    run_command(path, bound_git_command(), args, None, 2 * 1024 * 1024, None).await
}

/// Values whose appearance in live or final diagnostics would expose proxy credentials.
fn proxy_redactions(proxy: Option<&crate::RendererProxy>) -> Vec<Vec<u8>> {
    let mut secrets = Vec::new();
    for value in proxy
        .into_iter()
        .flat_map(|proxy| [&proxy.http, &proxy.https])
        .flatten()
    {
        secrets.push(value.as_bytes().to_vec());
        // cURL accepts credentials in the proxy authority. Redact both the exact
        // userinfo and password forms because connection failures often quote only
        // one of them rather than the complete proxy URL.
        let without_scheme = value
            .split_once("://")
            .map_or(value.as_str(), |(_, rest)| rest);
        let authority = without_scheme
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default();
        if let Some((userinfo, _)) = authority.rsplit_once('@') {
            secrets.push(userinfo.as_bytes().to_vec());
            if let Some((_, password)) = userinfo.split_once(':') {
                secrets.push(password.as_bytes().to_vec());
            }
        }
    }
    secrets.retain(|secret| !secret.is_empty());
    secrets.sort();
    secrets.dedup();
    secrets
}

fn secrets_with_proxy(
    secrets: Option<Vec<Vec<u8>>>,
    extra_redactions: &[Vec<u8>],
) -> Option<Vec<Vec<u8>>> {
    secrets.map(|mut secrets| {
        secrets.extend(extra_redactions.iter().cloned());
        secrets
    })
}

fn live_extra_redactions(live: Option<&LiveOutput>) -> &[Vec<u8>] {
    live.map_or(&[], |live| live.extra_redactions.as_slice())
}

/// Keep credential-manager prompts suppressed for background fetches while
/// allowing the normal interactive flow for user-initiated operations.
/// Run a remote fetch with proxy settings explicitly resolved by the host.
pub(crate) async fn run_bound_remote_fetch_with_proxy(
    path: &Path,
    args: &[OsString],
    is_background_task: bool,
    report_progress: bool,
    proxy: Option<&crate::RendererProxy>,
) -> Result<RawOutput> {
    run_bound_remote_operation(
        path,
        args,
        is_background_task,
        report_progress,
        false,
        None,
        proxy,
        None,
    )
    .await
    .map(|(output, _)| output)
}

/// Run a remote pull with Desktop's credential routing and host-resolved proxy.
pub(crate) async fn run_bound_remote_pull(
    path: &Path,
    args: &[OsString],
    report_progress: bool,
    proxy: Option<&crate::RendererProxy>,
) -> Result<RawOutput> {
    run_bound_remote_operation(path, args, false, report_progress, false, None, proxy, None)
        .await
        .map(|(output, _)| output)
}

pub(crate) struct BoundRemotePushOptions<'a> {
    pub(crate) report_progress: bool,
    pub(crate) observe_hooks: bool,
    pub(crate) hook_proxy: Option<crate::hook_proxy::HookProxy>,
    pub(crate) proxy: Option<&'a crate::RendererProxy>,
    pub(crate) operation_config_parameters: Option<&'a str>,
}

/// Push uses the same bounded output and credential policy as fetch, but may
/// additionally expose request-owned pre-push hook lifecycle events.
pub(crate) async fn run_bound_remote_push(
    path: &Path,
    args: &[OsString],
    options: BoundRemotePushOptions<'_>,
) -> Result<(RawOutput, bool)> {
    let BoundRemotePushOptions {
        report_progress,
        observe_hooks,
        hook_proxy,
        proxy,
        operation_config_parameters,
    } = options;
    run_bound_remote_operation(
        path,
        args,
        false,
        report_progress,
        observe_hooks,
        hook_proxy,
        proxy,
        operation_config_parameters,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_bound_remote_operation(
    path: &Path,
    args: &[OsString],
    is_background_task: bool,
    report_progress: bool,
    observe_hooks: bool,
    mut hook_proxy: Option<crate::hook_proxy::HookProxy>,
    proxy: Option<&crate::RendererProxy>,
    operation_config_parameters: Option<&str>,
) -> Result<(RawOutput, bool)> {
    let proxy_redactions = proxy_redactions(proxy);
    let mut command = bound_git_command();
    if let Some(proxy) = proxy {
        if let Some(value) = &proxy.http {
            command.env("http_proxy", value);
        }
        if let Some(value) = &proxy.https {
            command.env("https_proxy", value);
        }
    }
    // A renderer process-proxy token must never be inherited across requests.
    command.env_remove("PROCESS_PROXY_PORT");
    command.env_remove("PROCESS_PROXY_TOKEN");
    {
        for variable in [
            "DESKTOP_PORT",
            "DESKTOP_TRAMPOLINE_TOKEN",
            "GIT_ASKPASS",
            "GIT_USER_AGENT",
            "SSH_ASKPASS",
            "SSH_ASKPASS_REQUIRE",
            "DISPLAY",
            "GIT_SSH_COMMAND",
            crate::askpass::BROKER_ENV,
            crate::askpass::CAPABILITY_ENV,
        ] {
            command.env_remove(variable);
        }
    }
    // SSH askpass plumbing: passphrase and host-key prompts are answered
    // interactively through the owning renderer request. When no renderer
    // channel exists (non-interactive contexts) no plumbing is installed and
    // ssh authentication fails exactly as before.
    let askpass = crate::askpass::Askpass::start().await.ok().flatten();
    if let Some(askpass) = &askpass {
        for (key, value) in askpass.env() {
            command.env(key, value);
        }
    }
    if let Some(parameters) = operation_config_parameters {
        anyhow::ensure!(
            parameters.len() <= 256 * 1024 && !parameters.contains('\0'),
            "Invalid operation Git configuration"
        );
        let parameters = crate::git_credentials::parameters_with_operation_configuration(
            std::ffi::OsString::from(parameters),
        );
        command.env("GIT_CONFIG_PARAMETERS", parameters);
    }
    #[cfg(unix)]
    let trace = if observe_hooks {
        let (sender, request_id) = crate::hook_progress::sender()
            .ok_or_else(|| anyhow::anyhow!("Pre-push hook progress requires an active request"))?;
        let trace = crate::hook_trace::Trace::start_temporary("push", sender, request_id)?;
        command.env("GIT_TRACE2_EVENT", trace.path());
        Some(trace)
    } else {
        None
    };
    #[cfg(not(unix))]
    anyhow::ensure!(
        !observe_hooks,
        "Pre-push hook progress is unavailable on this platform"
    );
    // Never let an inherited progress path redirect Git LFS writes.
    command.env_remove("GIT_LFS_PROGRESS");
    command.env(
        "GCM_INTERACTIVE",
        if is_background_task { "0" } else { "1" },
    );
    let live = if report_progress {
        crate::hook_progress::sender().map(|(sender, request_id)| LiveOutput {
            sender,
            request_id,
            checkpoint: None,
            clone_progress: false,
            emit_clone_progress: false,
            extra_redactions: proxy_redactions.clone(),
            activity: None,
        })
    } else {
        None
    };
    let mut lfs = live
        .as_ref()
        .and_then(|_| crate::lfs_progress::ProgressFile::create().ok());
    if let Some(file) = &lfs {
        // `bound_git_command` has already applied the credential policy, so
        // only our private file, never an inherited path, reaches Git LFS.
        command.env("GIT_LFS_PROGRESS", file.path());
    }
    let work = run_command_inner(
        path,
        command,
        args,
        None,
        2 * 1024 * 1024,
        None,
        None,
        None,
        live.clone(),
    );
    tokio::pin!(work);
    // Keep this future alive across progress ticks: dropping an in-flight
    // decision would revoke its capability while Git is waiting for it.
    let decisions = async {
        match hook_proxy.as_mut() {
            Some(proxy) => loop {
                proxy.decide().await?;
            },
            None => std::future::pending::<anyhow::Result<()>>().await,
        }
    };
    tokio::pin!(decisions);
    let mut redactor = crate::stream_redaction::StreamRedactor::new();
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    let emit = |bytes: Vec<u8>| {
        if let Some(live) = &live {
            for chunk in bytes.chunks(8192) {
                let event = crate::hook_progress::CommitEvent::FetchOutput {
                    stream: "lfs",
                    data: STANDARD.encode(chunk),
                };
                let _ = live.sender.try_send((live.request_id, event));
            }
        }
    };
    let result = loop {
        tokio::select! {
            result = &mut work => break result,
            decision = &mut decisions => break decision.and_then(|()| unreachable!()),
            _ = tick.tick(), if lfs.is_some() => {
                if let Some(file) = &mut lfs {
                    let bytes = file.read_new().unwrap_or_default();
                    let secrets = secrets_with_proxy(
                        crate::git_credentials::live_output_secrets(false).await,
                        live_extra_redactions(live.as_ref()),
                    );
                    emit(redactor.push(&bytes, secrets));
                }
            }
        }
    };
    if let Some(file) = &mut lfs {
        loop {
            let bytes = file.read_new().unwrap_or_default();
            if bytes.is_empty() {
                break;
            }
            let secrets = secrets_with_proxy(
                crate::git_credentials::live_output_secrets(false).await,
                live_extra_redactions(live.as_ref()),
            );
            emit(redactor.push(&bytes, secrets));
        }
        let mut secrets = crate::git_credentials::live_output_secrets(true)
            .await
            .unwrap_or_default();
        secrets.extend(live_extra_redactions(live.as_ref()).iter().cloned());
        emit(redactor.finish(secrets));
    }
    #[cfg(unix)]
    let hook_failed = if let Some(trace) = trace {
        trace.finish().await
    } else {
        false
    };
    #[cfg(not(unix))]
    let hook_failed = false;
    result.map(|mut output| {
        for secret in &proxy_redactions {
            output.stdout = crate::git_credentials::redact_literal(output.stdout, secret);
            output.stderr = crate::git_credentials::redact_literal(output.stderr, secret);
        }
        (output, hook_failed)
    })
}

/// Run a local tracking-branch fetch with bounded output and explicit stdin.
pub(crate) async fn run_bound_local_fetch(
    path: &Path,
    args: &[OsString],
    input: Vec<u8>,
) -> Result<RawOutput> {
    let mut command = bound_git_command();
    command.env("GIT_REFLOG_ACTION", "pull");
    run_command(path, command, args, Some(input), 2 * 1024 * 1024, None).await
}

fn local_operation_live_output() -> Option<LiveOutput> {
    crate::hook_progress::sender().map(|(sender, request_id)| LiveOutput {
        sender,
        request_id,
        checkpoint: None,
        clone_progress: false,
        emit_clone_progress: false,
        extra_redactions: Vec::new(),
        activity: None,
    })
}

/// Continue a Git operation without invoking an inherited interactive editor.
pub(crate) async fn run_bound_noninteractive(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    let mut command = bound_git_command();
    command.env("GIT_EDITOR", ":");
    run_command(path, command, args, None, 2 * 1024 * 1024, None).await
}

/// Continue a Git operation while streaming its redacted output to the request owner.
pub(crate) async fn run_bound_noninteractive_with_progress(
    path: &Path,
    args: &[OsString],
) -> Result<RawOutput> {
    let mut command = bound_git_command();
    command.env("GIT_EDITOR", ":");
    run_command_inner(
        path,
        command,
        args,
        None,
        2 * 1024 * 1024,
        None,
        None,
        None,
        local_operation_live_output(),
    )
    .await
}

/// Run a host-edited operation while streaming its redacted output to the request owner.
pub(crate) async fn run_bound_editor(
    path: &Path,
    args: &[OsString],
    editor: &str,
) -> Result<RawOutput> {
    let mut command = bound_git_command();
    command
        .env("GIT_EDITOR", editor)
        .env_remove("GIT_SEQUENCE_EDITOR")
        .env("TERM", "dumb");
    run_command_inner(
        path,
        command,
        args,
        None,
        2 * 1024 * 1024,
        None,
        None,
        None,
        local_operation_live_output(),
    )
    .await
}

/// Discover a repository without inherited command-scoped Git configuration.
pub(crate) async fn run_bound_discovery(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    run_bound_discovery_with_environment(path, args, &Default::default()).await
}

pub(crate) async fn run_bound_discovery_with_environment(
    path: &Path,
    args: &[OsString],
    environment: &std::collections::BTreeMap<String, Option<String>>,
) -> Result<RawOutput> {
    let mut command = bound_git_command();
    apply_environment(&mut command, environment)?;
    // Repository discovery must not become a hook or URL-rewrite execution
    // channel. Routing variables such as object directories still apply, but
    // renderer-owned configuration fragments do not alter discovery itself.
    command
        .env("GIT_CONFIG_COUNT", "0")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env_remove("GIT_CONFIG");
    run_command(path, command, args, None, 2 * 1024 * 1024, None).await
}

/// Branch switches and their hooks use native path semantics. Fix diagnostic
/// locale so local-overwrite refusal is distinguishable from other failures.
pub async fn run_checkout(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    let mut command = git_native_paths(None);
    command.env("LC_ALL", "C");
    run_command(path, command, args, None, 2 * 1024 * 1024, None).await
}

/// Run Git's conflict-marker diagnostic with a stable locale and an alternate index.
pub async fn conflict_markers(
    path: &Path,
    args: &[OsString],
    index: Option<&Path>,
) -> Result<RawOutput> {
    let mut command = git_command(index);
    command.env("LC_ALL", "C");
    run_command(path, command, args, None, 2 * 1024 * 1024, None).await
}

/// LFS queries must not implicitly install hooks while inspecting attributes.
pub async fn run_lfs(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    // git-lfs uses Git's :(attr:filter=lfs) pathspec internally on newer Git.
    // Literal-path settings belong to our direct Git calls, not its children.
    let mut command = git_native_paths(None);
    command.env("GIT_LFS_TRACK_NO_INSTALL_HOOKS", "1");
    run_command(path, command, args, None, 2 * 1024 * 1024, None).await
}

/// Ask Git to prepare its global config and print the path passed to its editor.
pub async fn global_config_path(path: &Path) -> Result<RawOutput> {
    let mut command = git_native_paths(None);
    command.env("GIT_EDITOR", "printf %s");
    run_command(
        path,
        command,
        &crate::args(&["config", "--edit", "--global"]),
        None,
        64 * 1024,
        None,
    )
    .await
}

/// Run initialization checks without inheriting a different Git worktree.
pub(crate) async fn initialization_command(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    let mut command = git_native_paths(None);
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        command.env_remove(variable);
    }
    run_command(path, command, args, None, 2 * 1024 * 1024, None).await
}

fn git_native_paths(index: Option<&Path>) -> Command {
    let mut command = git_base(index);
    command
        .env_remove("GIT_LITERAL_PATHSPECS")
        .env_remove("GIT_GLOB_PATHSPECS")
        .env_remove("GIT_NOGLOB_PATHSPECS")
        .env_remove("GIT_ICASE_PATHSPECS");
    command
}

pub(crate) fn git_command(index: Option<&Path>) -> Command {
    let mut command = git_base(index);
    command.arg("--literal-pathspecs");
    command
}

fn git_base(index: Option<&Path>) -> Command {
    git_base_with_color(index, true)
}

fn git_base_without_color(index: Option<&Path>) -> Command {
    git_base_with_color(index, false)
}

fn git_base_with_color(index: Option<&Path>, color: bool) -> Command {
    let mut command = Command::new("git");
    command.arg("--no-pager");
    if color {
        command.args(["-c", "color.ui=false"]);
    }
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_OPTIONAL_LOCKS", "0");
    crate::git_credentials::apply(&mut command);
    // Keep user/credential policy out of persisted guard scripts. Native Git
    // appends command-line hook overrides to PARAMETERS after this snapshot.
    if let Some(parameters) = crate::git_credentials::inherited_parameters() {
        command
            .env("DESKTOP_RS_GIT_BASE_PARAMETERS_PRESENT", "1")
            .env("DESKTOP_RS_GIT_BASE_PARAMETERS", parameters);
    } else {
        command
            .env("DESKTOP_RS_GIT_BASE_PARAMETERS_PRESENT", "0")
            .env_remove("DESKTOP_RS_GIT_BASE_PARAMETERS");
    }
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    command
}

/// Stream checkout-filter output without imposing the UI preview limit.
pub async fn git_to_file(path: &Path, args: &[OsString], output: &Path) -> Result<RawOutput> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(output)?;
    run_command(
        path,
        git_command(None),
        args,
        None,
        0,
        Some(tokio::fs::File::from_std(file)),
    )
    .await
}

/// Stream an already-open regular file to Git without reopening its pathname.
pub(crate) async fn git_from_file(
    path: &Path,
    args: &[OsString],
    input: std::fs::File,
) -> Result<RawOutput> {
    run_command_inner(
        path,
        git_command(None),
        args,
        None,
        2 * 1024 * 1024,
        None,
        None,
        Some(input),
        None,
    )
    .await
}

pub async fn run_gh(path: &Path, args: &[OsString], input: Option<Vec<u8>>) -> Result<RawOutput> {
    let mut command = Command::new("gh");
    command
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_PAGER", "cat")
        .env("NO_COLOR", "1");
    run_command(path, command, args, input, 2 * 1024 * 1024, None).await
}

/// Private API sessions capture credentials and responses without debug logging.
/// A supplied token is pinned in every gh credential environment variable; it
/// never appears in arguments or in this module's command diagnostics.
pub(crate) async fn run_gh_private(
    path: &Path,
    args: &[OsString],
    token: Option<&str>,
) -> Result<RawOutput> {
    run_gh_private_input(path, args, None, token).await
}

pub(crate) async fn run_gh_private_input(
    path: &Path,
    args: &[OsString],
    input: Option<Vec<u8>>,
    token: Option<&str>,
) -> Result<RawOutput> {
    run_command(
        path,
        private_gh_command(token),
        args,
        input,
        2 * 1024 * 1024,
        None,
    )
    .await
}

/// Inspect explicitly stored gh accounts without environment-token overrides.
pub(crate) async fn run_gh_stored(path: &Path, args: &[OsString]) -> Result<RawOutput> {
    run_command(path, stored_gh_command(), args, None, 2 * 1024 * 1024, None).await
}

fn stored_gh_command() -> Command {
    let mut command = private_gh_command(None);
    for variable in [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GH_ENTERPRISE_TOKEN",
        "GITHUB_ENTERPRISE_TOKEN",
    ] {
        command.env_remove(variable);
    }
    command
}

fn private_gh_command(token: Option<&str>) -> Command {
    let mut command = Command::new("gh");
    command
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_PAGER", "cat")
        .env("NO_COLOR", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1")
        .env_remove("GH_DEBUG")
        .env_remove("DEBUG")
        .env_remove("GH_REPO")
        .env_remove("GH_HOST");
    crate::git_credentials::apply(&mut command);
    if let Some(token) = token {
        for variable in [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GH_ENTERPRISE_TOKEN",
            "GITHUB_ENTERPRISE_TOKEN",
        ] {
            command.env(variable, token);
        }
    }
    command
}

/// Compare captured bytes with enough output budget for line-prefix overhead.
pub async fn diff_files(path: &Path, before: &Path, after: &Path) -> Result<RawOutput> {
    let mut command = Command::new("git");
    command.arg("--no-pager").env("GIT_OPTIONAL_LOCKS", "0");
    let mut args = crate::args(&[
        "diff",
        "--no-index",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--unified=3",
        "--",
    ]);
    args.extend([before.as_os_str().to_owned(), after.as_os_str().to_owned()]);
    run_command(path, command, &args, None, 8 * 1024 * 1024, None).await
}

#[cfg(test)]
mod tests;
