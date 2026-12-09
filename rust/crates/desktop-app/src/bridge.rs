//! The wry <-> Rust transport.
//!
//! Three pieces replace the legacy shell's `nodeIntegration: true` renderer:
//!
//! * a `desktop://` custom protocol serving the web layer (no `file://`, no
//!   Node filesystem access from JavaScript),
//! * an initialization script installing an `ipcRenderer`-compatible shim,
//! * an IPC handler receiving `window.ipc.postMessage` frames.
//!
//! `invoke` is implemented as a correlated request/response over
//! `postMessage` + `evaluate_script` rather than `fetch`. That avoids the
//! platform-specific CORS origins of custom schemes on WebView2 / WKWebView,
//! and keeps long-running git/API work off the webview resource thread. The
//! `/__invoke` custom-protocol endpoint is still provided for headless smoke
//! tests and non-webview clients.

use std::borrow::Cow;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use tao::event_loop::EventLoopProxy;
use wry::RequestAsyncResponder;

use crate::app::DesktopApp;
use crate::io::Lane;
use crate::io::executor::{Executor, ExecutorStats, Outcome, Task};
use crate::io::limits::MIB;
use crate::ipc::channels::{event, send as tx};
use crate::ipc::protocol::{IpcMessage, RpcResult};

use include_dir::{Dir, include_dir};

use crate::host::AppEvent;

static VITE_DIST: Dir = include_dir!("$DESKTOP_EMBEDDED_UI_DIR");
#[cfg(not(feature = "packaged-ui"))]
const DEV_VITE_DIST: &str = env!("DESKTOP_EMBEDDED_UI_DIR");

/// Injected before any page script runs. It defines `window.__desktop`,
/// `window.desktop` and an `ipcRenderer`-shaped object so the web frontend (or
/// a browser build of the legacy React renderer) needs no legacy shell globals.
pub const INIT_SCRIPT: &str =
    include_str!(concat!(env!("DESKTOP_EMBEDDED_UI_DIR"), "/ipc-shim.js"));

const JSON: &str = "application/json; charset=utf-8";

/// How long a normal request may wait for a worker before nobody is left to
/// answer it. The renderer gives up after 180 s, so this is shorter.
const RPC_DEADLINE: Duration = Duration::from_secs(170);
// Repository reads have a 60-second execution limit. Leave enough time for
// that limit before the renderer's 180-second IPC timeout.
const READ_QUEUE_DEADLINE: Duration = Duration::from_secs(110);

/// Simplex messages have no caller waiting for them.
const SEND_DEADLINE: Duration = Duration::from_secs(24 * 60 * 60);

/// Queued control requests: small messages, so the count is the real limit.
const CONTROL_CAPACITY: usize = 256;

/// `invokeSync` is served from a lane of its own. Only a few synchronous
/// requests are in flight at once, since the renderer blocks on each.
const SYNC_CAPACITY: usize = 8;
const SYNC_BYTES: usize = 64 * 1024;

// Repository requests poll nested async Git and recovery operations on the
// executor thread through Backend::read's runtime.block_on.
pub(crate) fn repository_executor(
    workers: usize,
    capacity: usize,
    byte_capacity: usize,
) -> std::io::Result<Executor> {
    named_repository_executor("desktop-io-long", workers, capacity, byte_capacity)
}

fn named_repository_executor(
    name: &'static str,
    workers: usize,
    capacity: usize,
    byte_capacity: usize,
) -> std::io::Result<Executor> {
    Executor::with_stack_size(name, workers, capacity, byte_capacity, 8 * 1024 * 1024)
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Incoming {
    Rpc {
        #[serde(rename = "__rpc")]
        id: u64,
        #[serde(rename = "__progress", default)]
        progress: bool,
        channel: String,
        #[serde(default)]
        args: Vec<Value>,
    },
    Send {
        channel: String,
        #[serde(default)]
        args: Vec<Value>,
    },
}

// Commit hook output and status must never be broadcast. An older renderer
// without request-owned progress cannot safely publish through this bridge.
fn requires_commit_progress(channel: &str, args: &[Value]) -> bool {
    channel == "desktop.backend.git_info"
        && args
            .first()
            .and_then(|value| value.get("operation"))
            .is_some_and(|operation| {
                operation.get("type").and_then(Value::as_str) == Some("commit_checkpoint")
                    && operation
                        .get("operation")
                        .and_then(|value| value.get("method"))
                        .and_then(Value::as_str)
                        == Some("publish_selected_commit")
            })
}

fn commit_progress_required() -> crate::error::AppError {
    crate::error::AppError::Coded {
        code: "unsupported".into(),
        message: "Request-owned commit progress is required; reload the renderer".into(),
    }
}

/// The admission lanes. Each has a fixed number of workers and a bounded
/// queue; nothing here creates a thread per request.
///
/// * `state` runs renderer commands in arrival order, through one worker.
/// * `control` takes stdin writes, stream acknowledgements and kills. Its
///   requests return at once, so it keeps moving while the others are busy.
/// * `short` and `long` take host IO, split by how long the work can take.
/// * `copilot` isolates Copilot runtime turns and assisted-commit execution
///   from interactive repository work.
/// * `sync` serves `invokeSync` only.
pub struct Bridge {
    app: std::sync::Arc<DesktopApp>,
    backend: std::sync::Arc<crate::backend::Backend>,
    /// Redirects worker results back to the event loop. Behind a mutex only
    /// because `EventLoopProxy` is cloned out for each request.
    proxy: Mutex<EventLoopProxy<AppEvent>>,
    state: Executor,
    control: Executor,
    short: Executor,
    long: Executor,
    copilot: Executor,
    sync: Executor,
}

/// Copilot runtime turns and assisted-commit execution can wait for minutes
/// (or for commit hooks). Keep them out of the interactive repository lane so
/// they cannot starve manual commits and status reads in unrelated repositories.
fn is_copilot_backend_request(channel: &str, args: &[Value]) -> bool {
    if channel == "desktop.backend.copilot" {
        return true;
    }
    if channel == "desktop.backend.read" {
        return args
            .first()
            .and_then(|value| value.get("method"))
            .and_then(Value::as_str)
            == Some("assisted_commit_create");
    }
    if channel != "desktop.backend.git_info" {
        return false;
    }
    matches!(
        args.first()
            .and_then(|value| value.get("operation"))
            .and_then(|operation| operation.get("type"))
            .and_then(Value::as_str),
        Some("copilot_probe" | "copilot_list_models" | "copilot_quota_snapshots")
    )
}

impl Bridge {
    pub fn new(
        app: std::sync::Arc<DesktopApp>,
        proxy: EventLoopProxy<AppEvent>,
    ) -> std::io::Result<std::sync::Arc<Self>> {
        let limits = app.resources.limits;
        let state = Executor::new(
            "desktop-state",
            1,
            limits.queued_requests,
            limits.queued_bytes,
        )?;
        let control = Executor::new("desktop-control", 1, CONTROL_CAPACITY, MIB)?;
        let short = Executor::new(
            "desktop-io-short",
            limits.short_workers,
            limits.queued_requests,
            limits.queued_bytes,
        )?;
        let long = repository_executor(
            limits.long_workers,
            limits.queued_requests,
            limits.queued_bytes,
        )?;
        let copilot = named_repository_executor(
            "desktop-copilot",
            limits.copilot_workers,
            limits.queued_requests,
            limits.queued_bytes,
        )?;
        let sync = Executor::new("desktop-io-sync", 1, SYNC_CAPACITY, SYNC_BYTES)?;
        let registry =
            desktop_backend::Registry::new(app.paths.user_data.join("repositories.json"));
        let copilot_root = app.paths.copilot_dir.clone();
        Ok(std::sync::Arc::new(Self {
            app,
            backend: std::sync::Arc::new(
                crate::backend::Backend::new(limits.queued_requests + limits.long_workers)?
                    .with_registry(registry)
                    .with_copilot_runtime_root(copilot_root),
            ),
            proxy: Mutex::new(proxy),
            state,
            control,
            short,
            long,
            copilot,
            sync,
        }))
    }

    fn proxy_handle(&self) -> EventLoopProxy<AppEvent> {
        self.proxy.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The executor that serves `channel`.
    fn executor_for(&self, channel: &str, args: &[Value]) -> &Executor {
        if matches!(
            channel,
            "desktop.backend.read" | "desktop.backend.copilot" | "desktop.backend.git_info"
        ) {
            return if is_copilot_backend_request(channel, args) {
                &self.copilot
            } else {
                &self.long
            };
        }
        if !crate::io::handles(channel) {
            return &self.state;
        }
        match crate::io::lane(channel) {
            Lane::Control => &self.control,
            Lane::Short => &self.short,
            Lane::Long => &self.long,
        }
    }

    /// Stop admissions on every lane. Follow this with `shutdown` to finish
    /// queued work; running tasks are tracked until they actually return.
    pub fn stop_admission(&self) {
        for executor in [
            &self.state,
            &self.control,
            &self.short,
            &self.long,
            &self.copilot,
            &self.sync,
        ] {
            executor.stop_admission();
        }
    }

    /// Stop admissions, request cancellation, and finish queued work. Running
    /// tasks may still need time to finish; use `wait_for_idle` to observe it.
    pub fn shutdown(&self) {
        // Close every admission gate first: a drained callback can block, and
        // no other lane may continue admitting work while that happens.
        self.stop_admission();
        self.backend.cancel_all();
        for executor in [
            &self.state,
            &self.control,
            &self.short,
            &self.long,
            &self.copilot,
            &self.sync,
        ] {
            executor.close();
        }
    }

    /// Wait for accepted work and drained callbacks to finish, using one shared
    /// deadline. Rejected admission callbacks are not tracked; their only work
    /// here is reporting the rejection, not mutating application storage. A
    /// false result means callers must not assume data is idle.
    pub fn wait_for_idle(&self, deadline: Instant) -> bool {
        [
            &self.state,
            &self.control,
            &self.short,
            &self.long,
            &self.copilot,
            &self.sync,
        ]
        .into_iter()
        .all(|executor| executor.wait_for_idle(deadline))
    }

    /// `window.ipc.postMessage` entry point. Runs on the webview callback
    /// thread, so it only admits work and never waits.
    pub fn handle_ipc(&self, body: &str) {
        match serde_json::from_str::<Incoming>(body) {
            Ok(Incoming::Rpc {
                id,
                channel,
                args,
                progress,
            }) => self.admit_rpc(id, channel, args, progress, body.len()),
            Ok(Incoming::Send { channel, args }) => self.admit_send(channel, args, body.len()),
            Err(_) => tracing::warn!(bytes = body.len(), "malformed IPC frame"),
        }
    }

    fn admit_rpc(&self, id: u64, channel: String, args: Vec<Value>, progress: bool, bytes: usize) {
        let lane = self.executor_for(&channel, &args);
        let proxy = self.proxy_handle();
        if requires_commit_progress(&channel, &args) && !progress {
            let _ = proxy.send_event(AppEvent::RpcResult {
                id,
                result: RpcResult::err(commit_progress_required()),
            });
            return;
        }
        let app = self.app.clone();
        let backend = self.backend.clone();
        let job = if matches!(
            channel.as_str(),
            "desktop.backend.read" | "desktop.backend.copilot" | "desktop.backend.git_info"
        ) {
            let admission = if channel == "desktop.backend.read" {
                backend.admit(args.clone())
            } else if channel == "desktop.backend.copilot" {
                backend.admit_copilot(args.clone())
            } else {
                backend.admit_git_info(args.clone())
            };
            match admission {
                Ok(job) => Some(job),
                Err(error) => {
                    let _ = proxy.send_event(AppEvent::RpcResult {
                        id,
                        result: RpcResult::err(error),
                    });
                    return;
                }
            }
        } else {
            None
        };
        let deadline = job
            .as_ref()
            .map_or_else(|| queue_deadline(&channel), |job| job.deadline);
        let task = Task::new(bytes, deadline, move |outcome| {
            let result = match outcome {
                Outcome::Run => run_channel(
                    &app,
                    &backend,
                    &channel,
                    args,
                    job,
                    Some((proxy.clone(), id)),
                ),
                other => refused(&channel, other),
            };
            let _ = proxy.send_event(AppEvent::RpcResult { id, result });
        });
        if let Err(task) = lane.submit(task) {
            task.finish(Outcome::Rejected);
        }
    }

    fn admit_send(&self, channel: String, args: Vec<Value>, bytes: usize) {
        if channel == "desktop.backend.hook_decision" {
            if let Some(value) = args.first() {
                if let (Some(id), Some(ignore)) = (
                    value.get("decision_id").and_then(Value::as_str),
                    value.get("ignore_failure").and_then(Value::as_bool),
                ) {
                    desktop_backend::hook_decision::resolve(id, ignore);
                }
            }
            return;
        }
        if channel == "desktop.backend.askpass_reply" {
            if let Some(value) = args.first() {
                if let Some(id) = value.get("prompt_id").and_then(Value::as_str) {
                    let secret = value
                        .get("secret")
                        .and_then(|secret| secret.as_str().map(str::to_owned));
                    desktop_backend::askpass::resolve(id, secret);
                }
            }
            return;
        }
        if channel == "desktop.backend.cancel" {
            if let Err(error) = self.backend.cancel(&args) {
                tracing::warn!(%error, "invalid backend cancellation");
            }
            return;
        }
        let lane = self.executor_for(&channel, &args);
        let proxy = self.proxy_handle();
        let app = self.app.clone();
        let outcome_channel = channel.clone();
        let task = Task::new(
            bytes,
            Instant::now() + SEND_DEADLINE,
            move |outcome| match outcome {
                Outcome::Run => {
                    let sent = if crate::io::handles(&channel) {
                        crate::io::invoke(&app, &channel, &args).map(|_| ())
                    } else {
                        app.send(&channel, args)
                    };
                    if let Err(error) = sent {
                        tracing::warn!(%channel, %error, "simplex IPC failed");
                        app.emit(
                            event::ERROR,
                            vec![json!({
                                "type": "ipc",
                                "channel": channel,
                                "message": error.to_string(),
                            })],
                        );
                    }
                    if channel == tx::RENDERER_READY {
                        // The renderer now has listeners registered; flush anything
                        // emitted during startup.
                        let _ = proxy.send_event(AppEvent::Flush);
                    }
                }
                Outcome::Rejected | Outcome::Expired => {
                    tracing::warn!(channel = %outcome_channel, ?outcome, "simplex IPC was not run");
                    app.emit(
                        event::ERROR,
                        vec![json!({
                            "type": "ipc",
                            "channel": outcome_channel,
                            "message": "EBUSY: QUEUE_FULL, the message was not admitted",
                        })],
                    );
                }
                Outcome::Shutdown => {}
            },
        );
        if let Err(task) = lane.submit(task) {
            task.finish(Outcome::Rejected);
        }
    }

    /// Admission counters for `__health`. Development tooling only.
    fn diagnostics(&self) -> Value {
        json!({
            "lanes": {
                "state": lane_json(self.state.stats()),
                "control": lane_json(self.control.stats()),
                "short": lane_json(self.short.stats()),
                "long": lane_json(self.long.stats()),
                "copilot": lane_json(self.copilot.stats()),
                "sync": lane_json(self.sync.stats()),
            },
            "io": crate::io::diagnostics(&self.app),
        })
    }

    /// `desktop://` custom protocol handler. Static assets answer inline;
    /// `__invoke` is moved to a worker so git/network calls never block the
    /// webview's resource thread.
    pub fn handle_protocol(
        &self,
        request: http::Request<Vec<u8>>,
        responder: RequestAsyncResponder,
    ) {
        let path = percent_decode(request.uri().path().trim_start_matches('/'));

        if path == "__health" {
            // Development counters ride along with the existing health probe.
            let info = match self.app.invoke("desktop.get-app-info", vec![]) {
                Ok(mut value) => {
                    if let Some(object) = value.as_object_mut() {
                        object.insert("resources".into(), self.diagnostics());
                    }
                    RpcResult::ok(value)
                }
                Err(error) => RpcResult::err(error),
            };
            responder.respond(response(200, JSON, info.to_bytes()));
            return;
        }

        // Metadata for the embedded renderer resources, so the `fs` shim can
        // answer stat/readdir for paths under the renderer's virtual app
        // directory.
        if path == "__bundle" {
            let target = request
                .uri()
                .query()
                .and_then(|query| query.split('&').find_map(|pair| pair.strip_prefix("path=")))
                .map(percent_decode)
                .unwrap_or_default();
            let entry = bundle_entry(&target, self.app.paths.copilot_dir.as_deref());
            responder.respond(response(200, JSON, entry.to_string().into_bytes()));
            return;
        }

        if path == "__invoke" {
            if request.method() != http::Method::POST {
                responder.respond(response(
                    405,
                    JSON,
                    RpcResult::err(crate::error::AppError::msg("__invoke requires POST"))
                        .to_bytes(),
                ));
                return;
            }
            // A body when the webview delivers one, otherwise the `payload`
            // query parameter (WebKitGTK drops custom-protocol bodies).
            let query_payload = request.uri().query().and_then(|query| {
                query
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("payload="))
                    .map(|value| percent_decode(value).into_bytes())
            });
            // `invokeSync` marks its requests with `sync=1`. The renderer is
            // blocked on those, so they take the reserved lane and only short
            // host IO; anything else must use the asynchronous API.
            let sync = request
                .uri()
                .query()
                .is_some_and(|query| query.split('&').any(|pair| pair == "sync=1"));
            let body = request.into_body();
            let body = if body.is_empty() {
                query_payload.unwrap_or_default()
            } else {
                body
            };
            let bytes = body.len();

            let message = match IpcMessage::parse(&body) {
                Ok(message) => message,
                Err(error) => {
                    responder.respond(response(200, JSON, RpcResult::err(error).to_bytes()));
                    return;
                }
            };
            let channel = message.channel.clone();
            if requires_commit_progress(&channel, &message.args) {
                responder.respond(response(
                    200,
                    JSON,
                    RpcResult::err(commit_progress_required()).to_bytes(),
                ));
                return;
            }
            if sync && !crate::io::allowed_synchronously(&channel, &message.args) {
                let error = crate::error::AppError::Coded {
                    code: "EINVAL".into(),
                    message: format!("EINVAL: {channel} is long work; use the asynchronous API"),
                };
                responder.respond(response(200, JSON, RpcResult::err(error).to_bytes()));
                return;
            }
            let lane = if sync {
                &self.sync
            } else {
                self.executor_for(&channel, &message.args)
            };
            let app = self.app.clone();
            let backend = self.backend.clone();
            let outcome_channel = channel.clone();
            let job = if matches!(
                channel.as_str(),
                "desktop.backend.read" | "desktop.backend.copilot" | "desktop.backend.git_info"
            ) {
                let admission = if channel == "desktop.backend.read" {
                    backend.admit(message.args.clone())
                } else if channel == "desktop.backend.copilot" {
                    backend.admit_copilot(message.args.clone())
                } else {
                    backend.admit_git_info(message.args.clone())
                };
                match admission {
                    Ok(job) => Some(job),
                    Err(error) => {
                        responder.respond(response(200, JSON, RpcResult::err(error).to_bytes()));
                        return;
                    }
                }
            } else {
                None
            };
            let deadline = job
                .as_ref()
                .map_or_else(|| queue_deadline(&channel), |job| job.deadline);
            let task = Task::new(bytes, deadline, move |outcome| {
                let result = match outcome {
                    Outcome::Run => run_channel(&app, &backend, &channel, message.args, job, None),
                    other => refused(&outcome_channel, other),
                };
                responder.respond(response(200, JSON, result.to_bytes()));
            });
            if let Err(task) = lane.submit(task) {
                task.finish(Outcome::Rejected);
            }
            return;
        }

        if path.contains("..") || path.contains('\\') || path.contains(':') {
            responder.respond(response(403, "text/plain", b"forbidden".to_vec()));
            return;
        }

        match asset(&path) {
            Some((mime, bytes)) => responder.respond(response_cached(
                200,
                &mime,
                bytes,
                asset_cache_control(&path),
            )),
            None => responder.respond(response(
                404,
                "text/plain; charset=utf-8",
                format!("asset not found: {path}").into_bytes(),
            )),
        }
    }
}

fn queue_deadline(channel: &str) -> Instant {
    Instant::now()
        + if matches!(
            channel,
            "desktop.backend.read" | "desktop.backend.copilot" | "desktop.backend.git_info"
        ) {
            READ_QUEUE_DEADLINE
        } else {
            RPC_DEADLINE
        }
}

/// Run a request on the current (worker) thread. Host IO and state commands
/// share this path because `DesktopApp::invoke` routes by channel.
fn run_channel(
    app: &std::sync::Arc<DesktopApp>,
    backend: &crate::backend::Backend,
    channel: &str,
    args: Vec<Value>,
    job: Option<crate::backend::ReadJob>,
    progress_target: Option<(EventLoopProxy<AppEvent>, u64)>,
) -> RpcResult {
    let result = if matches!(
        channel,
        "desktop.backend.read" | "desktop.backend.copilot" | "desktop.backend.git_info"
    ) {
        let progress = std::sync::Arc::new(
            move |event: desktop_backend::hook_progress::CommitEvent| match event {
                desktop_backend::hook_progress::CommitEvent::Hook(event) => {
                    if let Some((proxy, id)) = &progress_target {
                        let _ = proxy.send_event(AppEvent::RpcProgress { id: *id, payload: json!({"event":"commit_hook_progress","checkpoint_id":event.checkpoint_id,"hook_name":event.hook_name,"status":event.status}) });
                    }
                }
                desktop_backend::hook_progress::CommitEvent::HookDecision {
                    decision_id,
                    output,
                    hook_name,
                } => {
                    if let Some((proxy, id)) = &progress_target {
                        let mut payload = json!({"event":"hook_decision","decision_id":decision_id,"output":output});
                        if let Some(hook_name) = hook_name {
                            payload["hook_name"] = json!(hook_name);
                        }
                        let _ = proxy.send_event(AppEvent::RpcProgress { id: *id, payload });
                    }
                }
                desktop_backend::hook_progress::CommitEvent::Output {
                    checkpoint_id,
                    stream,
                    data,
                } => {
                    if let Some((proxy, id)) = &progress_target {
                        let _ = proxy.send_event(AppEvent::RpcProgress { id: *id, payload: json!({"event":"commit_output","checkpoint_id":checkpoint_id,"stream":stream,"data":data}) });
                    }
                }
                desktop_backend::hook_progress::CommitEvent::FetchOutput { stream, data } => {
                    if let Some((proxy, id)) = &progress_target {
                        let _ = proxy.send_event(AppEvent::RpcProgress {
                            id: *id,
                            payload: json!({"stream":stream,"data":data}),
                        });
                    }
                }
                desktop_backend::hook_progress::CommitEvent::AskpassPrompt {
                    prompt_id,
                    prompt,
                } => {
                    if let Some((proxy, id)) = &progress_target {
                        let _ = proxy.send_event(AppEvent::RpcProgress {
                            id: *id,
                            payload: json!({"event":"askpass_prompt","prompt_id":prompt_id,"prompt":prompt}),
                        });
                    }
                }
            },
        );
        backend.read_with_progress(
            job.expect("backend operation must be admitted"),
            Some(progress),
        )
    } else {
        app.invoke(channel, args)
    };
    match result {
        Ok(value) => RpcResult::ok(value),
        Err(error) => RpcResult::err(error),
    }
}

/// The answer for a request that never ran.
fn refused(channel: &str, outcome: Outcome) -> RpcResult {
    let error = match outcome {
        Outcome::Expired => crate::error::AppError::Coded {
            code: "ETIMEDOUT".into(),
            message: format!("ETIMEDOUT: {channel} was still queued when its deadline passed"),
        },
        Outcome::Rejected => crate::error::AppError::Coded {
            code: "EBUSY".into(),
            message: format!("EBUSY: QUEUE_FULL, {channel} was not admitted"),
        },
        Outcome::Shutdown => crate::error::AppError::msg(format!(
            "{channel} was cancelled: the application is closing"
        )),
        Outcome::Run => crate::error::AppError::msg("internal: a run outcome was refused"),
    };
    RpcResult::err(error)
}

fn lane_json(stats: ExecutorStats) -> Value {
    json!({
        "workers": stats.workers,
        "queued": stats.queued,
        "queuedBytes": stats.queued_bytes,
        "active": stats.active,
        "rejected": stats.rejected,
        "expired": stats.expired,
        "completed": stats.completed,
    })
}

/// A response that must never be cached: IPC results and dynamic data.
fn response(status: u16, content_type: &str, body: Vec<u8>) -> http::Response<Cow<'static, [u8]>> {
    response_cached(status, content_type, Cow::Owned(body), "no-store")
}

fn response_cached(
    status: u16,
    content_type: &str,
    body: Cow<'static, [u8]>,
    cache_control: &str,
) -> http::Response<Cow<'static, [u8]>> {
    http::Response::builder()
        .status(status)
        .header(http::header::CONTENT_TYPE, content_type)
        .header(http::header::CACHE_CONTROL, cache_control)
        .header(http::header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(body)
        .expect("valid response")
}

/// Cache policy for a renderer asset. Development always re-reads from disk.
/// Release files whose names carry a content hash never change, so they are
/// cached for good; other files, including `index.html`, revalidate.
fn asset_cache_control(path: &str) -> &'static str {
    if cfg!(debug_assertions) {
        "no-store"
    } else if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}

/// Load an asset, preferring the on-disk `out/vite-dist` in debug builds so
/// `cargo run` picks up the latest `pnpm vite:build` / `pnpm vite:dev`
/// output without needing a `cargo` rebuild. The embedded `VITE_DIST` is
/// the release fallback (single-file binary). Packaged builds disable disk
/// overrides altogether, including when debug assertions are enabled.
///
/// This is the correct answer to the hash churn problem: Vite writes
/// `assets/index-[hash].js` and a new `index.html` every build, but cargo's
/// `include_dir!` snapshot does not track that. Serving from disk in dev
/// makes `cargo run -p desktop-app` always serve the current hash.
#[cfg(not(feature = "packaged-ui"))]
fn load_disk(path: &str) -> Option<Vec<u8>> {
    let full = std::path::Path::new(DEV_VITE_DIST).join(path);
    // Don't escape the bundle root even in dev.
    if !full.starts_with(DEV_VITE_DIST) {
        return None;
    }
    std::fs::read(&full).ok()
}

fn asset(path: &str) -> Option<(Cow<'static, str>, Cow<'static, [u8]>)> {
    // The Vite build of the renderer: index.html, hashed bundles under
    // assets/ and the static resources the UI loads by URL.
    let path = if path.is_empty() { "index.html" } else { path };
    // Debug: always fresh from disk, so hashes never get stale.
    #[cfg(all(debug_assertions, not(feature = "packaged-ui")))]
    {
        if let Some(bytes) = load_disk(path) {
            return Some((mime_for(path).into(), Cow::Owned(bytes)));
        }
    }
    #[cfg(all(not(debug_assertions), not(feature = "packaged-ui")))]
    {
        if std::env::var("DESKTOP_SERVE_FROM_DISK").is_ok() {
            if let Some(bytes) = load_disk(path) {
                return Some((mime_for(path).into(), Cow::Owned(bytes)));
            }
        }
    }
    // Embedded bytes are borrowed from the binary, not copied per request.
    let file = VITE_DIST.get_file(path)?;
    Some((mime_for(path).into(), Cow::Borrowed(file.contents())))
}

/// Decode `%XX` escapes in a request path. Invalid escapes are kept verbatim;
/// the traversal checks run on the decoded result.
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(hi << 4 | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Describe a file under the Copilot SDK package. The renderer reads that
/// folder through the same bundle endpoint as the web build, but the files
/// live on disk next to the app, not in the embedded bundle.
fn copilot_entry(root: &std::path::Path, rest: &str) -> Value {
    if rest.split('/').any(|part| part == "..") {
        return Value::Null;
    }
    let target = if rest.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rest)
    };
    match std::fs::metadata(&target) {
        Ok(meta) if meta.is_file() => serde_json::json!({ "kind": "file", "size": meta.len() }),
        Ok(meta) if meta.is_dir() => {
            let mut entries: Vec<Value> = std::fs::read_dir(&target)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| {
                    let kind = entry.file_type().ok()?;
                    Some(serde_json::json!({
                        "name": entry.file_name().to_string_lossy(),
                        "isDirectory": kind.is_dir(),
                    }))
                })
                .collect();
            entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            serde_json::json!({ "kind": "directory", "entries": entries })
        }
        _ => Value::Null,
    }
}

/// Describe a resource: a file, a directory with its entries, or `null` when
/// absent. Non-packaged debug builds consult the on-disk bundle first to
/// discover new assets.
fn bundle_entry(path: &str, copilot_dir: Option<&std::path::Path>) -> Value {
    let path = path.trim_matches('/');
    if path.contains("..") || path.contains('\\') || path.contains(':') {
        return Value::Null;
    }
    if path == "copilot" || path.starts_with("copilot/") {
        return match copilot_dir {
            Some(root) => copilot_entry(
                root,
                path.strip_prefix("copilot")
                    .unwrap_or("")
                    .trim_start_matches('/'),
            ),
            None => Value::Null,
        };
    }
    // Debug: disk is authoritative for the current hash.
    #[cfg(all(debug_assertions, not(feature = "packaged-ui")))]
    {
        let base = std::path::Path::new(DEV_VITE_DIST).join(path);
        if base.is_file() {
            if let Ok(meta) = std::fs::metadata(&base) {
                return serde_json::json!({ "kind": "file", "size": meta.len() });
            }
        }
        if base.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&base) {
                let mut out: Vec<Value> = entries
                    .filter_map(|e| e.ok())
                    .map(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                        serde_json::json!({ "name": name, "isDirectory": is_dir })
                    })
                    .collect();
                out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
                return serde_json::json!({ "kind": "directory", "entries": out });
            }
        }
        // If disk missed (file not built yet), fall through to embedded.
    }
    if let Some(file) = VITE_DIST.get_file(path) {
        return serde_json::json!({ "kind": "file", "size": file.contents().len() });
    }
    let dir = if path.is_empty() {
        Some(&VITE_DIST)
    } else {
        VITE_DIST.get_dir(path)
    };
    match dir {
        Some(dir) => {
            let name = |entry: &std::path::Path| {
                entry
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            };
            let mut entries: Vec<Value> =
                dir.dirs()
                    .map(|d| serde_json::json!({ "name": name(d.path()), "isDirectory": true }))
                    .chain(dir.files().map(
                        |f| serde_json::json!({ "name": name(f.path()), "isDirectory": false }),
                    ))
                    .collect();
            entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            serde_json::json!({ "kind": "directory", "entries": entries })
        }
        None => Value::Null,
    }
}

fn mime_for(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => JSON,
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "md" | "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Serialize a JSON value so it can be embedded in a JavaScript expression
/// passed to `WebView::evaluate_script`. `U+2028`/`U+2029` are valid JSON but
/// terminate a JS string literal, so they must be escaped.
pub fn js_literal(value: &Value) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "null".to_string())
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copilot_lane_includes_runtime_turns_and_assisted_commit_execution() {
        assert!(is_copilot_backend_request(
            "desktop.backend.copilot",
            &[
                json!({"repository_path":"/repo","operation":{"method":"copilot_generate_commit_message"}})
            ]
        ));
        for operation in [
            "copilot_probe",
            "copilot_list_models",
            "copilot_quota_snapshots",
        ] {
            assert!(is_copilot_backend_request(
                "desktop.backend.git_info",
                &[json!({"operation":{"type":operation}})]
            ));
        }
        assert!(is_copilot_backend_request(
            "desktop.backend.read",
            &[json!({"repository_path":"/repo","method":"assisted_commit_create"})]
        ));

        assert!(!is_copilot_backend_request(
            "desktop.backend.git_info",
            &[
                json!({"operation":{"type":"commit_checkpoint","operation":{"method":"publish_selected_commit"}}})
            ]
        ));
        assert!(!is_copilot_backend_request(
            "desktop.backend.read",
            &[json!({"repository_path":"/repo","method":"status"})]
        ));
        assert!(!is_copilot_backend_request(
            "desktop.backend.read",
            &[json!({"repository_path":"/repo","method":"assisted_commit_validate_messages"})]
        ));
    }

    #[test]
    fn commit_progress_gate_recognizes_only_publish_requests() {
        let publish = vec![
            json!({"operation":{"type":"commit_checkpoint","operation":{"method":"publish_selected_commit"}}}),
        ];
        assert!(requires_commit_progress(
            "desktop.backend.git_info",
            &publish
        ));
        assert!(!requires_commit_progress("desktop.backend.read", &publish));
        assert!(!requires_commit_progress(
            "desktop.backend.git_info",
            &[
                json!({"operation":{"type":"commit_checkpoint","operation":{"method":"prepare_selected_commit"}}})
            ]
        ));
        let old: Incoming = serde_json::from_value(
            json!({"__rpc":1,"channel":"desktop.backend.git_info","args":publish}),
        )
        .unwrap();
        assert!(matches!(
            old,
            Incoming::Rpc {
                progress: false,
                ..
            }
        ));
        let new: Incoming = serde_json::from_value(
            json!({"__rpc":1,"__progress":true,"channel":"desktop.backend.git_info","args":[]}),
        )
        .unwrap();
        assert!(matches!(new, Incoming::Rpc { progress: true, .. }));
    }

    #[test]
    fn percent_decoding_handles_escapes_and_malformed_input() {
        assert_eq!(
            percent_decode("static/logo-64x64%402x.png"),
            "static/logo-64x64@2x.png"
        );
        assert_eq!(percent_decode("a%2e%2E/b"), "a../b");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
        assert_eq!(percent_decode("%41"), "A");
    }

    #[test]
    fn bundle_entries_describe_files_and_directories() {
        assert_eq!(bundle_entry("index.html", None)["kind"], "file");
        assert!(bundle_entry("index.html", None)["size"].as_u64().unwrap() > 0);

        let root = bundle_entry("", None);
        assert_eq!(root["kind"], "directory");
        let names: Vec<&str> = root["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"index.html") && names.contains(&"assets"));
        assert_eq!(bundle_entry("/assets/", None)["kind"], "directory");

        assert_eq!(bundle_entry("missing", None), Value::Null);
        assert_eq!(bundle_entry("../Cargo.toml", None), Value::Null);
    }

    #[test]
    fn copilot_paths_are_described_from_the_sdk_directory() {
        let root =
            std::env::temp_dir().join(format!("desktop-copilot-entry-{}", std::process::id()));
        std::fs::create_dir_all(root.join("prebuilds/linux-x64")).unwrap();
        std::fs::write(root.join("prebuilds/linux-x64/copilot-runtime"), b"runtime").unwrap();

        assert_eq!(
            bundle_entry("copilot/prebuilds/linux-x64/copilot-runtime", Some(&root))["kind"],
            "file"
        );
        assert_eq!(
            bundle_entry("copilot/prebuilds", Some(&root))["kind"],
            "directory"
        );
        assert_eq!(
            bundle_entry("copilot/prebuilds/linux-x64/missing", Some(&root)),
            Value::Null
        );
        assert_eq!(
            bundle_entry("copilot/../bridge.rs", Some(&root)),
            Value::Null
        );
        // Without an SDK install nothing under copilot/ exists.
        assert_eq!(bundle_entry("copilot/prebuilds", None), Value::Null);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn assets_resolve_with_a_content_type() {
        let (mime, bytes) = asset("").expect("index.html is embedded");
        assert_eq!(mime.as_ref(), "text/html; charset=utf-8");
        assert!(!bytes.is_empty());
        assert!(asset("does/not/exist.js").is_none());
        assert_eq!(mime_for("static/x.svg"), "image/svg+xml");
    }

    #[cfg(feature = "packaged-ui")]
    #[test]
    fn packaged_assets_and_listings_ignore_checkout_files() {
        let name = format!("packaging-probe-{}.txt", uuid::Uuid::new_v4());
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../out/vite-dist")
            .join(&name);
        struct RemoveFile(std::path::PathBuf);
        impl Drop for RemoveFile {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _cleanup = RemoveFile(path.clone());
        std::fs::write(&path, b"must not be served").unwrap();
        assert!(path.is_file());
        assert!(asset(&name).is_none());
        assert_eq!(bundle_entry(&name, None), Value::Null);
        assert!(path.is_file());
    }

    #[cfg(all(debug_assertions, not(feature = "packaged-ui")))]
    #[test]
    fn asset_prefers_fresh_disk_hash_in_dev() {
        // In debug the on-disk `out/vite-dist` is authoritative. Create a
        // fresh hashed name, verify `asset` returns it without rebuilding
        // the embedded snapshot from `include_dir!`.
        {
            let tmp = std::path::Path::new(DEV_VITE_DIST).join("assets/stale-check-0a1b2c.js");
            std::fs::create_dir_all(tmp.parent().unwrap()).unwrap();
            std::fs::write(&tmp, b"// fresh hash\n").unwrap();
            let got = asset("assets/stale-check-0a1b2c.js").expect("disk asset should be served");
            assert_eq!(got.1.as_ref(), b"// fresh hash\n".as_slice());
            assert_eq!(got.0.as_ref(), "text/javascript; charset=utf-8");
            std::fs::remove_file(&tmp).ok();
            assert!(
                asset("assets/stale-check-0a1b2c.js").is_none() || {
                    // Embedded fallback would not have this file, disk was cleaned
                    asset("assets/stale-check-0a1b2c.js").is_none()
                }
            );
        }
    }
    #[test]
    fn asset_cache_policy_depends_on_the_build_and_the_name() {
        if cfg!(debug_assertions) {
            // Development reloads must never see a stale bundle.
            assert_eq!(asset_cache_control("assets/index-0a1b2c.js"), "no-store");
            assert_eq!(asset_cache_control("index.html"), "no-store");
        } else {
            // Hashed names are immutable; HTML and other files revalidate.
            assert_eq!(
                asset_cache_control("assets/index-0a1b2c.js"),
                "public, max-age=31536000, immutable"
            );
            assert_eq!(asset_cache_control("index.html"), "no-cache");
            assert_eq!(asset_cache_control("emoji.json"), "no-cache");
        }
    }
}
