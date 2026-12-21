use super::{RawOutput, secrets_with_proxy};
use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{ffi::OsString, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

pub(super) async fn run_command(
    path: &Path,
    command: Command,
    args: &[OsString],
    input: Option<Vec<u8>>,
    output_limit: u64,
    output_file: Option<tokio::fs::File>,
) -> Result<RawOutput> {
    Box::pin(run_command_inner(
        path,
        command,
        args,
        input,
        output_limit,
        output_file,
        None,
        None,
        None,
    ))
    .await
}

#[derive(Clone)]
pub(super) struct LiveOutput {
    pub(super) sender: tokio::sync::mpsc::Sender<(u64, crate::hook_progress::CommitEvent)>,
    pub(super) request_id: u64,
    pub(super) checkpoint: Option<String>,
    pub(super) clone_progress: bool,
    pub(super) emit_clone_progress: bool,
    pub(super) extra_redactions: Vec<Vec<u8>>,
    /// Last clone-output activity (wall-clock millis), touched by the
    /// output readers. Clone runs arm a stall watchdog on it: a GitHub
    /// connection whose SYN is blackholed produces no output at all, and
    /// neither `http.connectTimeout` (ignored by this Git/curl stack for
    /// the connect phase) nor the process deadline bounds it usefully.
    pub(super) activity: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
}

pub(super) fn activity_now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Silence longer than this during a clone means the transport is stuck,
/// not merely slow: Git emits progress lines continuously during real
/// transfers, including server-side preparation phases for typical repos.
const CLONE_STALL: Duration = Duration::from_secs(90);

#[derive(Clone, Copy)]
pub(super) enum OutputSlice {
    Range(u64),
    PrefixAndDrain,
    BoundedBlob,
}

#[expect(
    clippy::too_many_arguments,
    reason = "Process I/O channels and limits have separate semantics"
)]
pub(super) async fn run_command_inner(
    path: &Path,
    command: Command,
    args: &[OsString],
    input: Option<Vec<u8>>,
    output_limit: u64,
    output_file: Option<tokio::fs::File>,
    prefix_offset: Option<OutputSlice>,
    input_file: Option<std::fs::File>,
    live: Option<LiveOutput>,
) -> Result<RawOutput> {
    run_command_inner_with_timeout(
        path,
        command,
        args,
        input,
        output_limit,
        output_file,
        prefix_offset,
        input_file,
        live,
        Duration::from_secs(120),
    )
    .await
}

/// The 120-second backstop fits ordinary Git plumbing, but a clone is a
/// long-running network transfer: callers pass the operation deadline
/// instead so a slow-but-progressing clone is not killed mid-transfer
/// (and a stalled one is bounded by the transport timeouts, not this).
#[expect(
    clippy::too_many_arguments,
    reason = "Process I/O channels and limits have separate semantics"
)]
pub(super) async fn run_command_inner_with_timeout(
    path: &Path,
    mut command: Command,
    args: &[OsString],
    input: Option<Vec<u8>>,
    output_limit: u64,
    output_file: Option<tokio::fs::File>,
    prefix_offset: Option<OutputSlice>,
    input_file: Option<std::fs::File>,
    live: Option<LiveOutput>,
    timeout: Duration,
) -> Result<RawOutput> {
    let cancellation = crate::cancellation::Cancellation::current();
    cancellation.check()?;
    #[cfg(unix)]
    command.process_group(0);
    let executable = command
        .as_std()
        .get_program()
        .to_string_lossy()
        .into_owned();
    let mut child = command
        .args(args)
        .current_dir(path)
        .stdin(if let Some(file) = input_file {
            Stdio::from(file)
        } else if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| {
            format!("start {executable}; verify it is installed and available on PATH")
        })?;
    let mut group = ProcessGroup::new(&child);
    let stall_activity = live
        .as_ref()
        .filter(|live| live.clone_progress)
        .and_then(|live| live.activity.clone());
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().context("capture stdout")?;
    let stderr = child.stderr.take().context("capture stderr")?;
    let result = {
        let work = async {
            let input_task = async move {
                if let (Some(mut stdin), Some(input)) = (stdin, input) {
                    if let Err(error) = stdin.write_all(&input).await
                        && error.kind() != std::io::ErrorKind::BrokenPipe
                    {
                        return Err(error);
                    }
                    if let Err(error) = stdin.shutdown().await
                        && error.kind() != std::io::ErrorKind::BrokenPipe
                    {
                        return Err(error);
                    }
                }
                Ok::<(), std::io::Error>(())
            };
            let stdout_live = live.clone();
            let output = async move {
                if let Some(mut file) = output_file {
                    let mut stdout = stdout;
                    tokio::io::copy(&mut stdout, &mut file).await?;
                    file.sync_all().await?;
                    Ok(Vec::new())
                } else if let Some(slice) = prefix_offset {
                    let mut stdout = stdout;
                    if let OutputSlice::Range(offset) = slice {
                        let skipped = tokio::io::copy(
                            &mut (&mut stdout).take(offset),
                            &mut tokio::io::sink(),
                        )
                        .await?;
                        if skipped != offset {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::UnexpectedEof,
                                "blob ended before requested offset",
                            ));
                        }
                    }
                    let mut bytes = Vec::new();
                    if matches!(slice, OutputSlice::BoundedBlob) {
                        return read_bounded(stdout, output_limit).await;
                    } else if matches!(slice, OutputSlice::PrefixAndDrain) {
                        let limit = output_limit as usize;
                        let mut buffer = vec![0_u8; 64 * 1024];
                        loop {
                            let count = stdout.read(&mut buffer).await?;
                            if count == 0 {
                                break;
                            }
                            let kept = count.min(limit - bytes.len());
                            if kept > 0 {
                                let needed = bytes.len() + kept;
                                if needed > bytes.capacity() {
                                    let step = if needed <= 1024 * 1024 {
                                        64 * 1024
                                    } else {
                                        1024 * 1024
                                    };
                                    let target = needed.next_multiple_of(step).min(limit);
                                    bytes.try_reserve_exact(target - bytes.len()).map_err(
                                        |_| {
                                            std::io::Error::other(
                                                "cannot allocate comparison snapshot",
                                            )
                                        },
                                    )?;
                                }
                                bytes.extend_from_slice(&buffer[..kept]);
                            }
                        }
                    } else {
                        (&mut stdout)
                            .take(output_limit)
                            .read_to_end(&mut bytes)
                            .await?;
                    }
                    Ok(bytes)
                } else {
                    Box::pin(read_output(stdout, output_limit, stdout_live, "stdout")).await
                }
            };
            let (stdout, stderr, status, ()) = tokio::try_join!(
                output,
                Box::pin(read_output(stderr, 2 * 1024 * 1024, live, "stderr")),
                child.wait(),
                input_task
            )?;
            Ok(RawOutput {
                code: status.code().unwrap_or(1),
                stdout,
                stderr,
            })
        };
        tokio::pin!(work);
        let mut stall = Box::pin(async move {
            if let Some(activity) = stall_activity {
                loop {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    let last = activity.load(std::sync::atomic::Ordering::Relaxed);
                    if activity_now_millis().saturating_sub(last) >= CLONE_STALL.as_millis() as u64
                    {
                        break;
                    }
                }
            } else {
                std::future::pending::<()>().await
            }
        });
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => {
                group.interrupt();
                let _ = tokio::time::timeout(Duration::from_secs(2), &mut work).await;
                Err(anyhow::anyhow!(cancellation.message()))
            },
            _ = &mut stall => {
                group.interrupt();
                let _ = tokio::time::timeout(Duration::from_secs(2), &mut work).await;
                Err(anyhow::anyhow!(format!(
                    "Clone stalled: no progress from Git for {} seconds; check your connection and retry",
                    CLONE_STALL.as_secs()
                )))
            },
            _ = tokio::time::sleep(timeout) => {
                group.interrupt();
                let _ = tokio::time::timeout(Duration::from_secs(2), &mut work).await;
                Err(anyhow::anyhow!(if cancellation.remote_mutation_started() {
                    format!(
                        "Command exceeded {} seconds; inspect GitHub before retrying: the remote mutation may have completed",
                        timeout.as_secs()
                    )
                } else {
                    format!(
                        "Command exceeded {} seconds; inspect repository state before retrying a mutation",
                        timeout.as_secs()
                    )
                }))
            },
            result = &mut work => result,
        }
    };
    if result.is_ok() {
        group.disarm();
    } else {
        group.terminate();
        // Wait for the direct child before releasing the repository lock.
        let _ = child.kill().await;
    }
    match result {
        // Private gh token capture must reach its bounded credential parser
        // unchanged. Session.run redacts published gh output itself; typed API
        // readers sanitize/whitelist private results. Git owns inherited hooks.
        Ok(mut output) if executable != "gh" => {
            // Blob bytes are repository data, not command diagnostics. Redacting
            // them would silently corrupt files that happen to contain a secret.
            let blob = prefix_offset.map(|_| std::mem::take(&mut output.stdout));
            let mut output = crate::git_credentials::redact(output).await;
            if let Some(blob) = blob {
                output.stdout = blob;
            }
            Ok(output)
        }
        Ok(output) => Ok(output),
        Err(error) => Err(error),
    }
}

/// A dropped future must also terminate hooks, credential helpers, and other descendants.
/// Unix commands have their own process group; Windows still uses direct-child cleanup.
pub(crate) struct ProcessGroup {
    #[cfg(unix)]
    pid: Option<i32>,
}
impl ProcessGroup {
    pub(crate) fn new(child: &tokio::process::Child) -> Self {
        #[cfg(not(unix))]
        let _ = child;
        Self {
            #[cfg(unix)]
            pid: child.id().and_then(|pid| i32::try_from(pid).ok()),
        }
    }
    pub(crate) fn disarm(&mut self) {
        #[cfg(unix)]
        {
            self.pid = None;
        }
    }
    pub(crate) fn interrupt(&self) {
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            // SAFETY: this process group was created specifically for the command.
            unsafe {
                libc::kill(-pid, libc::SIGINT);
            }
        }
    }
    pub(crate) fn terminate(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.pid.take() {
            // SAFETY: spawn used process_group(0); only this child's group is targeted.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
}
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.terminate();
    }
}

async fn read_output(
    mut reader: impl tokio::io::AsyncRead + Unpin,
    limit: u64,
    live: Option<LiveOutput>,
    stream: &'static str,
) -> std::io::Result<Vec<u8>> {
    let Some(live) = live else {
        return read_bounded(reader, limit).await;
    };
    if live.clone_progress {
        return read_clone_output(reader, limit, &live, stream).await;
    }
    let mut raw = Vec::new();
    let mut redactor = crate::stream_redaction::StreamRedactor::new();
    let mut buffer = Box::new([0; 8192]);
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    let mut sent = 0usize;
    let emit = |bytes: Vec<u8>, sent: &mut usize| {
        for chunk in bytes.chunks(8192) {
            if *sent >= 256 * 1024 {
                break;
            }
            *sent += chunk.len();
            let event = match &live.checkpoint {
                Some(checkpoint_id) => crate::hook_progress::CommitEvent::Output {
                    checkpoint_id: checkpoint_id.clone(),
                    stream,
                    data: STANDARD.encode(chunk),
                },
                None => crate::hook_progress::CommitEvent::FetchOutput {
                    stream,
                    data: STANDARD.encode(chunk),
                },
            };
            let _ = live.sender.try_send((live.request_id, event));
        }
    };
    loop {
        tokio::select! {
            read = reader.read(&mut buffer[..]) => {
                let count = read?;
                if count == 0 { break; }
                if raw.len().saturating_add(count) > limit as usize {
                    return Err(std::io::Error::other(format!("command output exceeds {limit} bytes; inspect state using the CLI")));
                }
                raw.extend_from_slice(&buffer[..count]);
                let secrets = secrets_with_proxy(
                    crate::git_credentials::live_output_secrets(false).await,
                    &live.extra_redactions,
                );
                emit(redactor.push(&buffer[..count], secrets), &mut sent);
            }
            _ = tick.tick() => {
                let secrets = secrets_with_proxy(
                    crate::git_credentials::live_output_secrets(false).await,
                    &live.extra_redactions,
                );
                emit(redactor.push(&[], secrets), &mut sent)
            },
        }
    }
    let mut secrets = crate::git_credentials::live_output_secrets(true)
        .await
        .unwrap_or_default();
    secrets.extend(live.extra_redactions.iter().cloned());
    emit(redactor.finish(secrets), &mut sent);
    Ok(raw)
}

/// Clone diagnostics can contain rewritten URLs and credentials unknown to
/// Desktop. Forward only a fixed Git phase and a numeric percentage, never
/// raw child output or remote-controlled text.
pub(super) async fn read_clone_output(
    mut reader: impl tokio::io::AsyncRead + Unpin,
    limit: u64,
    live: &LiveOutput,
    stream: &'static str,
) -> std::io::Result<Vec<u8>> {
    // Preserve both the beginning and end of the diagnostic stream. The
    // final fatal error is often after a large amount of progress output.
    // Always drain excess output so it cannot turn a successful clone into
    // a failed command or prevent Git from exiting.
    let maximum = limit as usize;
    let prefix_limit = maximum / 2;
    let tail_limit = maximum.saturating_sub(prefix_limit).saturating_sub(1);
    let mut prefix = Vec::new();
    let mut tail = std::collections::VecDeque::new();
    let mut truncated = false;
    let mut line = Vec::new();
    let mut discarded = false;
    // Keep at most six updates per phase, reserving a slot for 100%. This
    // bounds a whole clone to 48 messages, below the 64-message WS queue.
    let mut seen = [[false; 6]; 8];
    let mut buffer = Box::new([0_u8; 8192]);
    loop {
        let count = reader.read(&mut buffer[..]).await?;
        if count == 0 {
            break;
        }
        if let Some(activity) = &live.activity {
            activity.store(activity_now_millis(), std::sync::atomic::Ordering::Relaxed);
        }
        let head = count.min(prefix_limit.saturating_sub(prefix.len()));
        prefix.extend_from_slice(&buffer[..head]);
        tail.extend(buffer[head..count].iter().copied());
        if tail.len() > tail_limit {
            let excess = tail.len() - tail_limit;
            tail.drain(..excess);
            truncated = true;
        }
        if stream != "stderr" || !live.emit_clone_progress {
            continue;
        }
        for &byte in &buffer[..count] {
            if byte == b'\r' || byte == b'\n' {
                if !discarded
                    && let Some((phase, percent)) = clone_progress_line(&line)
                    && !seen[phase][(percent / 20) as usize]
                {
                    seen[phase][(percent / 20) as usize] = true;
                    let prefix = if CLONE_PROGRESS_PHASES[phase] == "Compressing objects" {
                        "remote: "
                    } else {
                        ""
                    };
                    let progress = format!(
                        "{prefix}{}: {percent}% ({percent}/100)\r",
                        CLONE_PROGRESS_PHASES[phase]
                    );
                    let event = crate::hook_progress::CommitEvent::FetchOutput {
                        stream: "stderr",
                        data: STANDARD.encode(progress),
                    };
                    let _ = live.sender.try_send((live.request_id, event));
                }
                line.clear();
                discarded = false;
            } else if line.len() < 1024 && !discarded {
                line.push(byte);
            } else {
                line.clear();
                discarded = true;
            }
        }
    }
    if truncated && maximum > 0 {
        // Keep unrelated head/tail fragments from forming a synthetic line.
        prefix.push(b'\n');
    }
    prefix.extend(tail);
    Ok(prefix)
}

const CLONE_PROGRESS_PHASES: [&str; 8] = [
    "Enumerating objects",
    "Counting objects",
    "Compressing objects",
    "Receiving objects",
    "Resolving deltas",
    "Checking out files",
    "Updating files",
    "Filtering content",
];

fn clone_progress_line(line: &[u8]) -> Option<(usize, u8)> {
    let line = line.strip_prefix(b"remote: ").unwrap_or(line);
    for (index, phase) in CLONE_PROGRESS_PHASES.iter().enumerate() {
        let Some(rest) = line
            .strip_prefix(phase.as_bytes())
            .and_then(|s| s.strip_prefix(b":"))
        else {
            continue;
        };
        let rest = rest
            .strip_prefix(b" ")
            .map_or(rest, |_| rest.trim_ascii_start());
        let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        if !(1..=3).contains(&digits) || rest.get(digits) != Some(&b'%') {
            return None;
        }
        let percent = std::str::from_utf8(&rest[..digits])
            .ok()?
            .parse::<u8>()
            .ok()?;
        if percent > 100 {
            return None;
        }
        return Some((index, percent));
    }
    None
}

pub(super) async fn read_bounded(
    reader: impl tokio::io::AsyncRead + Unpin,
    limit: u64,
) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes).await?;
    if bytes.len() > limit as usize {
        return Err(std::io::Error::other(format!(
            "command output exceeds {limit} bytes; inspect state using the CLI"
        )));
    }
    Ok(bytes)
}
