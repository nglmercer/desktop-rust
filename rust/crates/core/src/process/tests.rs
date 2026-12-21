use super::*;

#[cfg(any(target_os = "linux", target_os = "android"))]
#[tokio::test]
async fn clone_inherits_child_local_directory_fd_without_persisting_it() {
    use std::os::fd::AsRawFd;
    let root = std::env::temp_dir().join(format!("desktop-child-fd-{}", uuid::Uuid::new_v4()));
    let source = root.join("source.git");
    let destination = root.join("destination");
    std::fs::create_dir_all(&destination).unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "--bare", "--quiet"])
        .arg(&source)
        .status()
        .unwrap();
    assert!(init.success());
    let handle = std::fs::File::open(&destination).unwrap();
    let fd = handle.as_raw_fd();
    assert_ne!(
        unsafe { libc::fcntl(fd, libc::F_GETFD) } & libc::FD_CLOEXEC,
        0
    );
    let args = vec![
        "clone".into(),
        "--no-checkout".into(),
        "--".into(),
        source.as_os_str().to_owned(),
        format!("/proc/self/fd/{fd}").into(),
    ];
    let result = run_clone_with_inherited_fd(&root, &args, false, &handle, None)
        .await
        .unwrap();
    assert_eq!(
        result.code,
        0,
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(destination.join(".git").is_dir());
    assert!(
        !std::fs::read_to_string(destination.join(".git/config"))
            .unwrap()
            .contains("/proc/self/fd")
    );
    assert_ne!(
        unsafe { libc::fcntl(fd, libc::F_GETFD) } & libc::FD_CLOEXEC,
        0
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[tokio::test]
async fn clone_rejects_directory_fd_overlapping_standard_stream() {
    use std::os::fd::{AsRawFd, FromRawFd};
    const CHILD: &str = "DESKTOP_TEST_CLONE_CLOSED_STDIN";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "process::tests::clone_rejects_directory_fd_overlapping_standard_stream",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let directory = std::fs::File::open(std::env::temp_dir()).unwrap();
    assert_eq!(unsafe { libc::dup2(directory.as_raw_fd(), 0) }, 0);
    let handle = unsafe { std::fs::File::from_raw_fd(0) };
    let error = run_clone_with_inherited_fd(Path::new("/"), &[], false, &handle, None)
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("standard stream"));
}

#[tokio::test]
async fn clone_progress_never_forwards_split_proxy_credentials() {
    let (sender, mut receiver) = tokio::sync::mpsc::channel(64);
    let live = LiveOutput {
        sender,
        request_id: 72,
        checkpoint: None,
        clone_progress: true,
        emit_clone_progress: true,
        extra_redactions: Vec::new(),
        activity: None,
    };
    let (mut writer, reader) = tokio::io::duplex(8);
    let producer = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        for piece in [
            "Receiving objects: 25% https://user:pa",
            "ss%40word@proxy.invalid\r",
            "remote: Counting objects: 100% Basic dXNlcjpwYXNz\n",
        ] {
            writer.write_all(piece.as_bytes()).await.unwrap();
            tokio::task::yield_now().await;
        }
    });
    let raw = read_clone_output(reader, 1024, &live, "stderr")
        .await
        .unwrap();
    producer.await.unwrap();
    assert!(String::from_utf8(raw).unwrap().contains("pass%40word"));
    let mut progress = Vec::new();
    while let Ok((_, event)) = receiver.try_recv() {
        if let crate::hook_progress::CommitEvent::FetchOutput { data, .. } = event {
            progress.push(String::from_utf8(STANDARD.decode(data).unwrap()).unwrap());
        }
    }
    assert_eq!(
        progress,
        [
            "Receiving objects: 25% (25/100)\r",
            "Counting objects: 100% (100/100)\r"
        ]
    );
}

#[tokio::test]
async fn clone_progress_filters_secrets_and_duplicate_bursts() {
    let (sender, mut receiver) = tokio::sync::mpsc::channel(64);
    let live = LiveOutput {
        sender,
        request_id: 71,
        checkpoint: None,
        clone_progress: true,
        emit_clone_progress: true,
        extra_redactions: Vec::new(),
        activity: None,
    };
    let mut raw =
        b"fatal: https://user:SECRET@example.invalid/\nremote: Receiving objects: 25% SECRET\r"
            .to_vec();
    for _ in 0..500 {
        raw.extend_from_slice(b"Receiving objects: 25% token=SECRET\r");
    }
    for percent in 0..100 {
        raw.extend_from_slice(format!("Receiving objects: {percent}% SECRET\r").as_bytes());
    }
    raw.extend_from_slice(
        b"Receiving objects: 100% SECRET\rResolving deltas: 100% SECRET\rCounting objects: 101%\r",
    );
    raw.extend_from_slice(&vec![b'x'; 2048]);
    raw.extend_from_slice(b"Receiving objects: 90% secret\r");
    let captured = read_clone_output(raw.as_slice(), 2 * 1024 * 1024, &live, "stderr")
        .await
        .unwrap();
    assert_eq!(captured, raw);
    let mut progress = Vec::new();
    while let Ok((id, event)) = receiver.try_recv() {
        assert_eq!(id, 71);
        if let crate::hook_progress::CommitEvent::FetchOutput { stream, data } = event {
            assert_eq!(stream, "stderr");
            progress.push(String::from_utf8(STANDARD.decode(data).unwrap()).unwrap());
        }
    }
    assert_eq!(
        progress,
        [
            "Receiving objects: 25% (25/100)\r",
            "Receiving objects: 0% (0/100)\r",
            "Receiving objects: 40% (40/100)\r",
            "Receiving objects: 60% (60/100)\r",
            "Receiving objects: 80% (80/100)\r",
            "Receiving objects: 100% (100/100)\r",
            "Resolving deltas: 100% (100/100)\r"
        ]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn clone_progress_drains_excess_output_and_keeps_failure_tail() {
    for (code, report_progress) in [(0, true), (9, true), (0, false), (9, false)] {
        let suffix = if code == 0 {
            "completed"
        } else {
            "fatal: Authentication failed for 'https://user:SECRET@example.invalid/repo'"
        };
        let shell = format!(
            "alias.probe=!printf 'Receiving objects: 25%% (1/4)\\r' >&2; head -c 2200000 /dev/zero | tr '\\000' x; head -c 2200000 /dev/zero | tr '\\000' y >&2; printf '\\n%s\\n' \"{suffix}\" >&2; exit {code}"
        );
        let command = crate::args(&["-c", &shell, "probe"]);
        let (sender, mut receiver) = tokio::sync::mpsc::channel(64);
        let result = crate::hook_progress::scope(
            sender,
            73,
            run_clone(&std::env::temp_dir(), &command, report_progress),
        )
        .await
        .unwrap();
        assert_eq!(result.code, code);
        assert!(result.stdout.len() <= 2 * 1024 * 1024);
        assert!(result.stderr.len() <= 2 * 1024 * 1024);
        assert!(result.stderr.ends_with(format!("{suffix}\n").as_bytes()));
        if code != 0 {
            assert_eq!(
                crate::fetch_error::classify(&result.stderr, &result.stdout, None),
                Some("https_authentication_failed")
            );
        }
        while let Ok((_, event)) = receiver.try_recv() {
            if let crate::hook_progress::CommitEvent::FetchOutput { data, .. } = event {
                assert!(
                    !STANDARD
                        .decode(data)
                        .unwrap()
                        .windows(6)
                        .any(|w| w == b"SECRET")
                );
            }
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn assisted_commit_emits_request_owned_hook_progress() {
    use std::os::unix::fs::PermissionsExt;
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root =
        std::env::temp_dir().join(format!("desktop-assisted-hooks-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let _cleanup = Cleanup(root.clone());
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .unwrap();
    assert!(init.success());
    let hook = root.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let args = crate::args(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "core.hooksPath=.git/hooks",
        "commit",
        "--allow-empty",
        "-F",
        "-",
    ]);
    let (sender, mut receiver) = tokio::sync::mpsc::channel(64);
    let output = crate::hook_progress::scope(
        sender.clone(),
        42,
        run_assisted_private_commit(
            &root,
            &args,
            b"message\n".to_vec(),
            &Default::default(),
            "assisted-test",
            #[cfg(unix)]
            None,
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        output.code,
        0,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut hooks = Vec::new();
    while let Ok((request, event)) = receiver.try_recv() {
        if let crate::hook_progress::CommitEvent::Hook(hook) = event {
            hooks.push((request, hook.checkpoint_id, hook.hook_name, hook.status));
        }
    }
    assert_eq!(
        hooks,
        [
            (
                42,
                "assisted-test".to_owned(),
                "pre-commit".to_owned(),
                "started"
            ),
            (
                42,
                "assisted-test".to_owned(),
                "pre-commit".to_owned(),
                "finished"
            )
        ]
    );

    let user_trace = root.join("user-trace.json");
    let global_config = root.join("trace-global-config");
    let system_config = root.join("trace-system-config");
    std::fs::write(
        &global_config,
        format!("[trace2]\n eventTarget = {}\n", user_trace.display()),
    )
    .unwrap();
    std::fs::write(&system_config, "").unwrap();
    let mut environment = std::collections::BTreeMap::new();
    environment.insert(
        "GIT_CONFIG_GLOBAL".to_owned(),
        Some(global_config.to_string_lossy().into_owned()),
    );
    environment.insert(
        "GIT_CONFIG_SYSTEM".to_owned(),
        Some(system_config.to_string_lossy().into_owned()),
    );
    let output = crate::hook_progress::scope(
        sender,
        42,
        run_assisted_private_commit(
            &root,
            &args,
            b"message\n".to_vec(),
            &environment,
            "assisted-test",
            #[cfg(unix)]
            None,
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        output.code,
        0,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let trace = std::fs::read_to_string(&user_trace).unwrap();
    assert!(trace.contains("\"event\":\"child_start\""));
    assert!(trace.contains("\"hook_name\":\"pre-commit\""));
    let mut private_hooks = 0;
    while let Ok((_, event)) = receiver.try_recv() {
        if matches!(event, crate::hook_progress::CommitEvent::Hook(_)) {
            private_hooks += 1;
        }
    }
    assert_eq!(private_hooks, 0);
}

#[cfg(unix)]
#[tokio::test]
async fn clone_runner_cancellation_stops_the_child_process_group() {
    let root = std::env::temp_dir().join(format!("desktop-clone-cancel-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let started = root.join("started");
    let after = root.join("after");
    let quote = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
    let command = crate::args(&[
        "-c",
        &format!(
            "alias.probe=!printf x > {}; sleep 3; printf x > {}",
            quote(&started),
            quote(&after)
        ),
        "probe",
    ]);
    let cancellation = crate::cancellation::Cancellation::default();
    let task = tokio::spawn(
        cancellation
            .clone()
            .scope(async move { run_clone(&root, &command, true).await }),
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    cancellation.cancel();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(!after.exists());
    std::fs::remove_dir_all(started.parent().unwrap()).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn remote_fetch_sets_credential_manager_interactivity_for_descendants() {
    let command = crate::args(&["-c", "alias.probe=!printf %s \"$GCM_INTERACTIVE\"", "probe"]);
    for (background, expected) in [(true, &b"0"[..]), (false, &b"1"[..])] {
        let result = run_bound_remote_fetch_with_proxy(
            &std::env::temp_dir(),
            &command,
            background,
            false,
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.code, 0);
        assert_eq!(result.stdout, expected);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn remote_fetch_ignores_inherited_lfs_progress_path() {
    const PROBE: &str = "DESKTOP_TEST_LFS_PROGRESS_INHERITANCE_CHILD";
    if std::env::var_os(PROBE).is_none() {
        // A separate test process avoids modifying the environment of
        // concurrently running tests.
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "process::tests::remote_fetch_ignores_inherited_lfs_progress_path",
            ])
            .env(PROBE, "1")
            .env("GIT_LFS_PROGRESS", "/untrusted/progress")
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }
    let command = crate::args(&[
        "-c",
        "alias.probe=!printf %s \"${GIT_LFS_PROGRESS-unset}\"",
        "probe",
    ]);
    let result =
        run_bound_remote_fetch_with_proxy(&std::env::temp_dir(), &command, false, false, None)
            .await
            .unwrap();
    assert_eq!(result.code, 0);
    assert_eq!(result.stdout, b"unset");
}

#[cfg(unix)]
#[tokio::test]
async fn remote_fetch_streams_request_owned_git_and_lfs_output() {
    let (sender, mut receiver) = tokio::sync::mpsc::channel(32);
    let command = crate::args(&[
        "-c",
        "alias.probe=!printf 'Receiving objects: 50%% (1/2)\\r' >&2; printf 'download 1/2 4/8 example\\n' >> \"$GIT_LFS_PROGRESS\"",
        "probe",
    ]);
    let output = crate::hook_progress::scope(
        sender,
        42,
        run_bound_remote_fetch_with_proxy(&std::env::temp_dir(), &command, false, true, None),
    )
    .await
    .unwrap();
    assert_eq!(output.code, 0);
    let mut git = Vec::new();
    let mut lfs = Vec::new();
    while let Ok((request, event)) = receiver.try_recv() {
        assert_eq!(request, 42);
        if let crate::hook_progress::CommitEvent::FetchOutput { stream, data } = event {
            let bytes = STANDARD.decode(data).unwrap();
            match stream {
                "stderr" => git.extend(bytes),
                "lfs" => lfs.extend(bytes),
                _ => {}
            }
        }
    }
    assert!(String::from_utf8_lossy(&git).contains("Receiving objects"));
    assert!(String::from_utf8_lossy(&lfs).contains("download 1/2"));
}

#[test]
fn bad_revision_classification_does_not_hide_other_git_failures() {
    let output = |code, stderr: &[u8]| RawOutput {
        code,
        stdout: Vec::new(),
        stderr: stderr.to_vec(),
    };
    assert!(output(128, b"fatal: bad revision 'missing..HEAD'\n").bad_revision());
    assert!(!output(0, b"fatal: bad revision 'missing'\n").bad_revision());
    assert!(!output(128, b"fatal: not a git repository\n").bad_revision());
    assert!(!output(128, b"fatal: bad revision 'unterminated\n").bad_revision());
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "streams 70 MB from a Git alias"]
async fn oversized_comparison_capture_preserves_git_failure() {
    let command = crate::args(&[
        "-c",
        "alias.probe=!head -c 70000002 /dev/zero; echo failed >&2; exit 9",
        "probe",
    ]);
    let output = run_comparison_snapshot(&std::env::temp_dir(), &command)
        .await
        .unwrap();
    assert_eq!(
        output.stdout.len(),
        crate::comparison_snapshots::MAX_BYTES + 1
    );
    assert_eq!(output.code, 9);
    assert!(String::from_utf8_lossy(&output.stderr).contains("failed"));
}

#[cfg(unix)]
#[tokio::test]
async fn small_comparison_capture_does_not_reserve_the_full_limit() {
    let command = crate::args(&["-c", "alias.probe=!printf small", "probe"]);
    let output = run_comparison_snapshot(&std::env::temp_dir(), &command)
        .await
        .unwrap();
    assert_eq!(output.stdout, b"small");
    assert!(output.stdout.capacity() <= 64 * 1024);
}
#[test]
fn private_api_commands_pin_credentials_without_logging_or_repository_defaults() {
    let command = private_gh_command(Some("synthetic-session-token"));
    let environment: std::collections::BTreeMap<_, _> = command.as_std().get_envs().collect();
    for variable in ["GH_DEBUG", "DEBUG", "GH_REPO", "GH_HOST"] {
        assert_eq!(environment.get(std::ffi::OsStr::new(variable)), Some(&None));
    }
    for variable in [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GH_ENTERPRISE_TOKEN",
        "GITHUB_ENTERPRISE_TOKEN",
    ] {
        assert_eq!(
            environment.get(std::ffi::OsStr::new(variable)),
            Some(&Some(std::ffi::OsStr::new("synthetic-session-token")))
        );
    }
    assert_eq!(command.as_std().get_args().count(), 0);
    let acquisition = private_gh_command(None);
    let environment: std::collections::BTreeMap<_, _> = acquisition.as_std().get_envs().collect();
    assert_eq!(
        environment.get(std::ffi::OsStr::new("GH_DEBUG")),
        Some(&None)
    );
    assert_eq!(environment.get(std::ffi::OsStr::new("DEBUG")), Some(&None));
    assert!(!environment.contains_key(std::ffi::OsStr::new("GH_TOKEN")));
}

#[test]
fn stored_account_commands_ignore_every_environment_token() {
    let command = stored_gh_command();
    let environment: std::collections::BTreeMap<_, _> = command.as_std().get_envs().collect();
    for variable in [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GH_ENTERPRISE_TOKEN",
        "GITHUB_ENTERPRISE_TOKEN",
        "GH_DEBUG",
        "DEBUG",
        "GH_REPO",
        "GH_HOST",
    ] {
        assert_eq!(environment.get(std::ffi::OsStr::new(variable)), Some(&None));
    }
    assert_eq!(command.as_std().get_args().count(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn installed_gh_named_user_never_falls_back_to_conflicting_environment_tokens() {
    use std::{
        io::Write,
        os::unix::fs::{OpenOptionsExt, PermissionsExt},
    };
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let directory = std::env::temp_dir().join(format!("desktop-gh-named-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&directory).unwrap();
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
    let _cleanup = Cleanup(directory.clone());
    let mut probe = stored_gh_command();
    probe.arg("--version").env("GH_CONFIG_DIR", &directory);
    match probe.output().await {
        Ok(output) if output.status.success() => {}
        _ => {
            eprintln!("SKIP: installed gh named-user contract requires gh on PATH");
            return;
        }
    }
    let mut help = stored_gh_command();
    help.args(["auth", "token", "--help"])
        .env("GH_CONFIG_DIR", &directory);
    match help.output().await {
        Ok(output)
            if output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("--no-refresh") => {}
        _ => {
            eprintln!("SKIP: installed gh named-user contract requires auth token --no-refresh");
            return;
        }
    }
    // Unique user names ensure this fixture can never select an existing
    // real keychain entry, even on a developer's logged-in machine.
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let active = format!("ActiveFixture-{nonce}");
    let chosen = format!("ChosenFixture-{nonce}");
    let missing = format!("MissingFixture-{nonce}");
    let mut configuration = String::new();
    for host in ["github.com", "account-fixture.invalid"] {
        configuration.push_str(&format!("{host}:\n    user: {active}\n    oauth_token: synthetic-active\n    git_protocol: https\n    users:\n        {active}:\n            oauth_token: synthetic-active\n        {chosen}:\n            oauth_token: synthetic-named\n"));
    }
    let path = directory.join("hosts.yml");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(configuration.as_bytes()).unwrap();
    drop(file);
    for host in ["github.com", "account-fixture.invalid"] {
        for (user, available) in [
            (chosen.clone(), true),
            (chosen.to_ascii_lowercase(), false),
            (missing.clone(), false),
        ] {
            let mut command = stored_gh_command();
            command.env("GH_CONFIG_DIR", &directory);
            for variable in [
                "GH_TOKEN",
                "GITHUB_TOKEN",
                "GH_ENTERPRISE_TOKEN",
                "GITHUB_ENTERPRISE_TOKEN",
            ] {
                command.env(variable, "synthetic-conflicting-environment");
            }
            let output = run_command(
                &directory,
                command,
                &crate::args(&[
                    "auth",
                    "token",
                    "--hostname",
                    host,
                    "--user",
                    &user,
                    "--no-refresh",
                ]),
                None,
                64 * 1024,
                None,
            )
            .await
            .unwrap();
            if available {
                assert_eq!(output.code, 0, "named stored-account lookup failed");
                assert!(
                    output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout)
                        == b"synthetic-named",
                    "gh did not select the explicitly named synthetic account"
                );
            } else {
                assert_eq!(
                    output.code, 1,
                    "missing named-account lookup unexpectedly succeeded"
                );
                assert!(
                    output.stdout.is_empty(),
                    "missing named-account lookup emitted a credential"
                );
            }
        }
    }
    assert!(
        std::fs::read(&path).unwrap() == configuration.as_bytes(),
        "read-only token lookup rewrote the isolated gh configuration"
    );
}

#[test]
fn proxy_redactions_cover_full_userinfo_and_password_forms() {
    let proxy = crate::RendererProxy {
        http: Some("http://user:pass%40word@proxy.invalid:8080".into()),
        https: Some("proxy-user:proxy-pass@proxy.invalid:8081".into()),
    };
    let secrets = proxy_redactions(Some(&proxy));
    for expected in [
        "http://user:pass%40word@proxy.invalid:8080",
        "user:pass%40word",
        "pass%40word",
        "proxy-user:proxy-pass@proxy.invalid:8081",
        "proxy-user:proxy-pass",
        "proxy-pass",
    ] {
        assert!(secrets.iter().any(|secret| secret == expected.as_bytes()));
    }
    assert!(secrets.iter().all(|secret| !secret.is_empty()));
}

#[tokio::test]
async fn output_limit_boundary() {
    let bytes = vec![b'x'; 2 * 1024 * 1024 + 1];
    assert!(
        read_bounded(bytes.as_slice(), 2 * 1024 * 1024)
            .await
            .is_err()
    );
    assert_eq!(
        read_bounded(&bytes[..bytes.len() - 1], 2 * 1024 * 1024)
            .await
            .unwrap()
            .len(),
        bytes.len() - 1
    );
}
