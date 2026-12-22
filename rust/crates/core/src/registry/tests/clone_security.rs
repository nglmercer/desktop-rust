use super::super::*;
use super::support::*;

#[test]
fn ordinary_clone_rejects_sensitive_destinations_before_creation() {
    let fixture = RegistryFixture::new();
    let home = fixture.directory.join("home");
    let app_data = fixture.directory.join("app-data");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&app_data).unwrap();
    for path in [
        home.clone(),
        home.join(".ssh/repository"),
        home.join(".SSH/repository"),
        home.join(".gnupg/repository"),
        home.join(".config/git/repository"),
        home.join(".cOnFiG/git/repository"),
        home.join(".gitconfig/repository"),
        app_data.join("repository"),
    ] {
        assert!(
            ensure_ordinary_clone_destination(&path, Some(&home), Some(&app_data)).is_err(),
            "{}",
            path.display()
        );
    }
    assert!(
        ensure_ordinary_clone_destination(
            &home.join("projects/repository"),
            Some(&home),
            Some(&app_data)
        )
        .is_ok()
    );
    assert!(
        ensure_ordinary_clone_destination(
            &home.join(".ssh-backup/repository"),
            Some(&home),
            Some(&app_data)
        )
        .is_ok()
    );
    assert!(!home.join(".ssh").exists());
    assert!(!home.join("projects").exists());
}
#[test]
fn ordinary_clone_resolves_missing_parent_components() {
    let fixture = RegistryFixture::new();
    let home = fixture.directory.join("home");
    fs::create_dir(&home).unwrap();
    let path = home.join("new/../repository");
    assert_eq!(
        canonical_clone_candidate(&path).unwrap(),
        crate::display_canonical(home.join("repository"))
    );
    assert!(ensure_ordinary_clone_destination(&path, Some(&home), None).is_ok());
    assert!(!home.join("new").exists());
    assert!(!home.join("repository").exists());

    // Git's destination preparation may create these parents before
    // traversing `..`, even though the final path is outside `.ssh`.
    let through_sensitive = home.join(".ssh/new/../../repository");
    assert!(ensure_ordinary_clone_destination(&through_sensitive, Some(&home), None).is_err());
    assert!(!home.join(".ssh").exists());
}
#[cfg(unix)]
#[test]
fn ordinary_clone_resolves_symlinks_before_parent_components() {
    use std::os::unix::fs::symlink;
    let fixture = RegistryFixture::new();
    let outside = fixture.directory.join("outside");
    let target = outside.join("target");
    fs::create_dir_all(&target).unwrap();
    let alias = fixture.directory.join("alias");
    symlink(&target, &alias).unwrap();
    let candidate = alias.join("../repository");
    assert_eq!(
        canonical_clone_candidate(&candidate).unwrap(),
        outside.join("repository")
    );
}
#[cfg(unix)]
#[test]
fn ordinary_clone_rejects_symlink_aliases_of_sensitive_directories() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let fixture = RegistryFixture::new();
    let home = fixture.directory.join("home");
    let protected = fixture.directory.join("protected");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&protected).unwrap();
    fs::create_dir(fixture.directory.join("elsewhere")).unwrap();
    symlink(&protected, home.join(".ssh")).unwrap();
    symlink(&protected, fixture.directory.join("alias")).unwrap();
    symlink(&home, fixture.directory.join("home-alias")).unwrap();
    #[cfg(not(target_os = "macos"))]
    symlink(fixture.directory.join("elsewhere"), home.join(".SSH")).unwrap();
    symlink(
        fixture.directory.join("elsewhere"),
        fixture.directory.join("appdata-alias"),
    )
    .unwrap();
    assert!(
        ensure_ordinary_clone_destination(
            &fixture.directory.join("alias/new/repo"),
            Some(&home),
            None
        )
        .is_err()
    );
    assert!(!protected.join("new").exists());
    assert!(
        ensure_ordinary_clone_destination(
            &fixture.directory.join("home-alias/.SSH/repo"),
            Some(&home),
            None
        )
        .is_err()
    );
    assert!(
        ensure_ordinary_clone_destination(
            &fixture.directory.join("elsewhere/repo"),
            None,
            Some(&fixture.directory.join("appdata-alias")),
        )
        .is_err()
    );
    // An inaccessible destination must not be treated as a missing path.
    // Root can traverse mode-000 directories, so exercise this when the
    // current user is subject to normal Unix permission checks.
    if unsafe { libc::geteuid() } != 0 {
        let inaccessible = fixture.directory.join("inaccessible");
        fs::create_dir(&inaccessible).unwrap();
        symlink(&inaccessible, fixture.directory.join("inaccessible-alias")).unwrap();
        fs::set_permissions(&inaccessible, fs::Permissions::from_mode(0o000)).unwrap();
        let result = ensure_ordinary_clone_destination(
            &fixture.directory.join("inaccessible-alias/repo"),
            Some(&home),
            None,
        );
        fs::set_permissions(&inaccessible, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(result.is_err());
    }
}
#[cfg(unix)]
#[tokio::test]
async fn ordinary_clone_checks_sensitive_home_before_running_git() {
    use std::process::Command;
    const CHILD: &str = "DESKTOP_TEST_ORDINARY_CLONE_HOME";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = PathBuf::from(root);
        let source = root.join("source.git");
        assert!(
            Command::new("git")
                .args(["init", "--bare", "-q"])
                .arg(&source)
                .status()
                .unwrap()
                .success()
        );
        let protected = root.join(".ssh/new/repository");
        let error = clone_repository(source.to_str().unwrap(), &protected)
            .await
            .err()
            .expect("sensitive path must fail");
        assert!(error.to_string().contains("sensitive system location"));
        assert!(!root.join(".ssh").exists());
        let destination = root.join("projects/repository");
        clone_repository(source.to_str().unwrap(), &destination)
            .await
            .unwrap();
        assert!(destination.join(".git").is_dir());
        let through_missing_parent = root.join("new/../second");
        clone_repository(source.to_str().unwrap(), &through_missing_parent)
            .await
            .unwrap();
        assert!(root.join("second/.git").is_dir());
        return;
    }
    let fixture = RegistryFixture::new();
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "registry::tests::ordinary_clone_checks_sensitive_home_before_running_git",
            "--nocapture",
        ])
        .env_clear()
        .envs(std::env::vars_os().filter(|(key, _)| !key.to_string_lossy().starts_with("GIT_")))
        .env(CHILD, &fixture.directory)
        .env("HOME", &fixture.directory)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env(
            "GIT_CONFIG_GLOBAL",
            fixture.directory.join("missing-config"),
        )
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}
#[cfg(unix)]
#[tokio::test]
async fn clone_options_preserve_branch_recursive_and_default_behavior() {
    use std::process::Command;
    const CHILD: &str = "DESKTOP_TEST_CLONE_OPTIONS_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let fixture = RegistryFixture::new();
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "registry::tests::clone_options_preserve_branch_recursive_and_default_behavior",
                "--nocapture",
            ])
            .env(CHILD, &fixture.directory)
            .env("HOME", &fixture.directory)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                fixture.directory.join("missing-config"),
            )
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let root = PathBuf::from(std::env::var_os(CHILD).unwrap());
    let git = |dir: &Path, arguments: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(arguments)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let source = root.join("source");
    let sub = root.join("sub");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&sub).unwrap();
    for dir in [&source, &sub] {
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["config", "user.name", "Test"]);
        git(dir, &["config", "user.email", "test@example.invalid"]);
        git(dir, &["config", "commit.gpgsign", "false"]);
        fs::write(dir.join("file"), "initial\n").unwrap();
        git(dir, &["add", "file"]);
        git(dir, &["commit", "-qm", "initial"]);
    }
    git(
        &source,
        &["submodule", "add", "-q", sub.to_str().unwrap(), "nested"],
    );
    git(&source, &["commit", "-qm", "submodule"]);
    git(&source, &["checkout", "-qb", "feature"]);
    fs::write(source.join("feature"), "selected\n").unwrap();
    git(&source, &["add", "feature"]);
    git(&source, &["commit", "-qm", "feature"]);
    git(&source, &["checkout", "-q", "main"]);

    let recursive = root.join("recursive");
    clone_repository_with_options(
        source.to_str().unwrap(),
        &recursive,
        CloneOptions {
            branch: Some("feature".into()),
            default_branch: Some("fallback".into()),
            recursive: true,
            report_progress: false,
            proxy: None,
            allow_protocol: Some("file".into()),
            config_parameters: None,
            account: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        git(&recursive, &["symbolic-ref", "--short", "HEAD"]),
        "feature"
    );
    assert_eq!(
        fs::read_to_string(recursive.join("nested/file")).unwrap(),
        "initial\n"
    );
    let ordinary = root.join("ordinary");
    clone_repository(source.to_str().unwrap(), &ordinary)
        .await
        .unwrap();
    assert!(
        !ordinary.join("nested/file").exists(),
        "legacy endpoint remains non-recursive"
    );

    let file_url = format!("file://{}", source.display());
    let denied = root.join("denied");
    assert!(
        clone_repository_with_options(
            &file_url,
            &denied,
            CloneOptions {
                allow_protocol: Some("https".into()),
                ..CloneOptions::default()
            }
        )
        .await
        .is_err()
    );
    assert!(!denied.exists());
    let allowed = root.join("allowed");
    clone_repository_with_options(
        &file_url,
        &allowed,
        CloneOptions {
            allow_protocol: Some("ext:file:ext.exe".into()),
            ..CloneOptions::default()
        },
    )
    .await
    .unwrap();
    assert!(allowed.join(".git").is_dir());

    let empty = root.join("empty.git");
    git(&root, &["init", "--bare", "-q", empty.to_str().unwrap()]);
    let legacy_empty = root.join("empty-legacy");
    git(
        &root,
        &[
            "-c",
            "init.defaultBranch=fallback",
            "clone",
            "--",
            empty.to_str().unwrap(),
            legacy_empty.to_str().unwrap(),
        ],
    );
    let empty_clone = root.join("empty-clone");
    clone_repository_with_options(
        empty.to_str().unwrap(),
        &empty_clone,
        CloneOptions {
            default_branch: Some("fallback".into()),
            ..CloneOptions::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        git(&empty_clone, &["symbolic-ref", "--short", "HEAD"]),
        git(&legacy_empty, &["symbolic-ref", "--short", "HEAD"])
    );
    let invalid = root.join("missing-parent").join("invalid");
    assert!(
        clone_repository_with_options(
            source.to_str().unwrap(),
            &invalid,
            CloneOptions {
                branch: Some("--upload-pack=bad".into()),
                ..CloneOptions::default()
            }
        )
        .await
        .is_err()
    );
    assert!(!invalid.parent().unwrap().exists());
}
#[cfg(unix)]
#[tokio::test]
async fn recursive_clone_blocks_rewritten_external_submodule_helper() {
    use std::{os::unix::fs::PermissionsExt, process::Command};
    const CHILD: &str = "DESKTOP_TEST_CLONE_SUBMODULE_PROTOCOL_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let fixture = RegistryFixture::new();
        let root = fixture.directory.clone();
        let helper = root.join("external-helper");
        fs::write(
            &helper,
            "#!/bin/sh\n: > \"$DESKTOP_CLONE_TEST_MARKER\"\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let config = root.join("gitconfig");
        assert!(
            Command::new("git")
                .args(["config", "--file"])
                .arg(&config)
                .arg(format!("url.ext::{}.insteadOf", helper.display()))
                .arg("https://unsafe.invalid/repo")
                .status()
                .unwrap()
                .success()
        );
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "registry::tests::recursive_clone_blocks_rewritten_external_submodule_helper",
                "--nocapture",
            ])
            .env(CHILD, &root)
            .env("HOME", &root)
            .env("GIT_CONFIG_GLOBAL", &config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "file:ext")
            .env("DESKTOP_CLONE_TEST_MARKER", root.join("executed"))
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(!root.join("executed").exists());
        return;
    }
    let root = PathBuf::from(std::env::var_os(CHILD).unwrap());
    let git = |dir: &Path, arguments: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(arguments)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let source = root.join("source");
    let sub = root.join("sub");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&sub).unwrap();
    for dir in [&source, &sub] {
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["config", "user.name", "Test"]);
        git(dir, &["config", "user.email", "test@example.invalid"]);
        git(dir, &["config", "commit.gpgsign", "false"]);
        git(dir, &["commit", "--allow-empty", "-qm", "initial"]);
    }
    git(
        &source,
        &["submodule", "add", "-q", sub.to_str().unwrap(), "nested"],
    );
    git(
        &source,
        &[
            "config",
            "-f",
            ".gitmodules",
            "submodule.nested.url",
            "https://unsafe.invalid/repo",
        ],
    );
    git(&source, &["add", ".gitmodules", "nested"]);
    git(&source, &["commit", "-qm", "submodule"]);
    let control = Command::new("git")
        .args(["clone", "--recursive", "--"])
        .arg(&source)
        .arg(root.join("control"))
        .output()
        .unwrap();
    assert!(!control.status.success());
    assert!(
        root.join("executed").exists(),
        "control must run the fixture helper"
    );
    fs::remove_file(root.join("executed")).unwrap();
    assert!(
        clone_repository_with_options(
            source.to_str().unwrap(),
            &root.join("guarded"),
            CloneOptions {
                recursive: true,
                ..CloneOptions::default()
            }
        )
        .await
        .is_err()
    );
    assert!(
        !root.join("executed").exists(),
        "guarded recursive clone must not run external helper"
    );
}
#[cfg(unix)]
#[tokio::test]
async fn clone_and_initialize_report_open_failures_in_their_own_context() {
    use std::{os::unix::fs::PermissionsExt, process::Command};
    const CHILD: &str = "DESKTOP_TEST_REPOSITORY_OPEN_ERROR_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let fixture = RegistryFixture::new();
        let root = fixture.directory.clone();
        let bin = root.join("bin");
        fs::create_dir(&bin).unwrap();
        let git = bin.join("git");
        fs::write(&git, "#!/bin/sh\ncase \" $* \" in\n  *\" config --get init.defaultbranch \"*) exit 1;;\n  *\" rev-parse --show-toplevel \"*) echo synthetic-open-secret >&2; exit 128;;\n  *) exit 0;;\nesac\n").unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
        let mut path = std::ffi::OsString::from(bin);
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "registry::tests::clone_and_initialize_report_open_failures_in_their_own_context",
                "--nocapture",
            ])
            .env(CHILD, &root)
            .env("PATH", path)
            .env("HOME", &root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let root = PathBuf::from(std::env::var_os(CHILD).unwrap());
    let initial = root.join("initial");
    let cloned = root.join("cloned");
    fs::create_dir(&initial).unwrap();
    fs::create_dir(&cloned).unwrap();
    let error = initialize(&initial)
        .await
        .err()
        .expect("initialize open must fail");
    assert!(error.to_string().contains("not a working tree"));
    assert!(!error.to_string().contains("Clone completed"));
    let error = clone_repository("https://example.invalid/repo", &cloned)
        .await
        .err()
        .expect("clone open must fail");
    assert!(error.to_string().contains("Clone completed"));
    assert!(!format!("{error:?}").contains("synthetic-open-secret"));
}
#[tokio::test]
async fn ordinary_clone_account_rejects_bad_ids() {
    let fixture = RegistryFixture::new();
    let destination = fixture.directory.join("cloned");
    for id in [0, 9_007_199_254_740_992] {
        let error = clone_repository_with_options(
            "https://github.com/owner/repo",
            &destination,
            CloneOptions {
                account: Some(CloneAccount {
                    host: "github.com".into(),
                    login: "alice".into(),
                    id,
                }),
                ..CloneOptions::default()
            },
        )
        .await
        .err()
        .expect("clone must reject invalid account IDs");
        assert_eq!(error.to_string(), "Invalid repository account actor ID");
    }
}
#[cfg(unix)]
#[tokio::test]
async fn ordinary_clone_account_rejects_mismatched_and_non_https_destinations() {
    let fixture = RegistryFixture::new();
    for (url, message) in [
        (
            "https://enterprise.example/owner/repo",
            "Clone account belongs to a different host",
        ),
        (
            "ssh://git@github.com/owner/repo",
            "Assigned credentials require HTTPS",
        ),
        (
            "file:///var/lib/repo.git",
            "Assigned credentials require HTTPS",
        ),
    ] {
        let destination = fixture
            .directory
            .join(format!("cloned-{}", uuid::Uuid::new_v4()));
        let error = clone_repository_with_options(
            url,
            &destination,
            CloneOptions {
                account: Some(valid_clone_account()),
                ..CloneOptions::default()
            },
        )
        .await
        .err()
        .expect("clone must reject this destination");
        assert_eq!(error.to_string(), message, "{url}");
        assert!(!destination.join(".git").exists());
    }
}
#[test]
fn clone_error_messages_are_fixed_and_useful() {
    let classify = |stderr: &str| {
        clone_failure_message(&process::RawOutput {
            code: 128,
            stdout: Vec::new(),
            stderr: stderr.as_bytes().to_vec(),
        })
    };
    for (diagnostic, expected) in [
        (
            "fatal: Authentication failed for 'https://user:secret@example.invalid/repo'",
            "Clone authentication failed",
        ),
        (
            "fatal: unable to access 'https://secret.example/repo': Could not resolve host: secret.example",
            "remote host could not be reached",
        ),
        (
            "fatal: repository '/private/secret' does not exist",
            "remote repository could not be accessed",
        ),
        ("fatal: unexpected secret diagnostics", "Clone failed"),
    ] {
        let message = classify(diagnostic);
        assert!(message.contains(expected), "{message}");
        assert!(!message.contains("secret"));
    }
}
#[cfg(unix)]
#[tokio::test]
async fn clone_errors_do_not_expose_direct_or_rewritten_secrets() {
    use std::{net::TcpListener, process::Command, time::Duration};
    const CHILD: &str = "DESKTOP_TEST_CLONE_ERROR_CHILD";
    const SECRET: &str = "synthetic-clone-secret";
    if std::env::var_os(CHILD).is_none() {
        let fixture = RegistryFixture::new();
        let root = fixture.directory.clone();
        let config = root.join("gitconfig");
        // Git's real diagnostic includes the rewritten path. The sentinel
        // stands in for sensitive material introduced by user config.
        let rewritten = format!("file://{}", root.join(SECRET).display());
        let setting = format!("url.{rewritten}.insteadOf");
        assert!(
            Command::new("git")
                .args(["config", "--file"])
                .arg(&config)
                .arg(setting)
                .arg("https://fixture.invalid/repo")
                .status()
                .unwrap()
                .success()
        );
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "registry::tests::clone_errors_do_not_expose_direct_or_rewritten_secrets",
                "--nocapture",
            ])
            .env(CHILD, &root)
            .env("HOME", &root)
            .env("GIT_CONFIG_GLOBAL", &config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("NO_PROXY", "*")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_ALLOW_PROTOCOL")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let root = PathBuf::from(std::env::var_os(CHILD).unwrap());
    let raw = Command::new("git")
        .args(["clone", "--", "https://fixture.invalid/repo"])
        .arg(root.join("raw-control"))
        .output()
        .unwrap();
    assert!(!raw.status.success());
    assert!(
        String::from_utf8_lossy(&raw.stderr).contains(SECRET),
        "control did not produce a sensitive diagnostic"
    );
    let error = clone_repository("https://fixture.invalid/repo", &root.join("rewritten"))
        .await
        .err()
        .expect("rewritten clone must fail");
    assert!(
        error
            .to_string()
            .contains("remote repository could not be accessed")
    );
    assert!(!format!("{error:?}").contains(SECRET));

    // Direct URL userinfo is independently covered using a closed local
    // port; no external network or real credential is involved.
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let url = format!("http://user:{SECRET}@127.0.0.1:{port}/repo");
    let error = tokio::time::timeout(
        Duration::from_secs(8),
        clone_repository(&url, &root.join("direct")),
    )
    .await
    .unwrap()
    .err()
    .expect("unreachable clone must fail");
    assert!(!format!("{error:?}").contains(SECRET));
    assert!(!error.to_string().contains("user:"));
}
#[cfg(unix)]
#[tokio::test]
async fn clone_rejects_rewritten_external_helpers_even_with_allowlist() {
    use std::{os::unix::fs::PermissionsExt, process::Command};
    const CHILD: &str = "DESKTOP_TEST_CLONE_PROTOCOL_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let fixture = RegistryFixture::new();
        let root = fixture.directory.clone();
        let script = root.join("external-helper");
        fs::write(
            &script,
            "#!/bin/sh\n: > \"$DESKTOP_CLONE_TEST_MARKER\"\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let config = root.join("gitconfig");
        let setting = format!("url.ext::{}.insteadOf", script.display());
        assert!(
            Command::new("git")
                .args(["config", "--file"])
                .arg(&config)
                .arg(setting)
                .arg("https://unsafe.invalid/repo")
                .status()
                .unwrap()
                .success()
        );
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "registry::tests::clone_rejects_rewritten_external_helpers_even_with_allowlist",
                "--nocapture",
            ])
            .env(CHILD, &root)
            .env("HOME", &root)
            .env("GIT_CONFIG_GLOBAL", &config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "file:ext:ext.exe")
            .env("DESKTOP_CLONE_TEST_MARKER", root.join("executed"))
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(!root.join("executed").exists());
        return;
    }
    let root = PathBuf::from(std::env::var_os(CHILD).unwrap());
    let source = root.join("source.git");
    assert!(
        Command::new("git")
            .args(["init", "--bare", "-q"])
            .arg(&source)
            .status()
            .unwrap()
            .success()
    );
    // Prove that this isolated rewrite really invokes only our fixture
    // helper without the guard; otherwise an unused config would make the
    // negative assertion below vacuous.
    let control = Command::new("git")
        .args(["clone", "--", "https://unsafe.invalid/repo"])
        .arg(root.join("control"))
        .output()
        .unwrap();
    assert!(!control.status.success());
    assert!(root.join("executed").exists());
    fs::remove_file(root.join("executed")).unwrap();
    assert!(
        clone_repository("https://unsafe.invalid/repo", &root.join("blocked"))
            .await
            .is_err()
    );
    assert!(!root.join("executed").exists());
    assert!(
        clone_repository("ext.exe::invalid", &root.join("blocked-exe"))
            .await
            .is_err()
    );
    let local = format!("file://{}", source.display());
    assert!(
        clone_repository(&local, &root.join("allowed"))
            .await
            .is_ok()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn clone_imports_existing_clone_and_repairs_partial_clone() {
    use std::process::Command;
    const CHILD: &str = "DESKTOP_TEST_CLONE_IMPORT_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let fixture = RegistryFixture::new();
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "registry::tests::clone_imports_existing_clone_and_repairs_partial_clone",
                "--nocapture",
            ])
            .env(CHILD, &fixture.directory)
            .env("HOME", &fixture.directory)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                fixture.directory.join("missing-config"),
            )
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let root = PathBuf::from(std::env::var_os(CHILD).unwrap());
    let git = |dir: &Path, arguments: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(arguments)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let run = |arguments: &[&str]| {
        let output = Command::new("git").args(arguments).output().unwrap();
        assert!(
            output.status.success(),
            "git failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };

    let source = root.join("source");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    git(&source, &["config", "user.name", "Test"]);
    git(&source, &["config", "user.email", "test@example.invalid"]);
    git(&source, &["config", "commit.gpgsign", "false"]);
    fs::write(source.join("file"), "initial\n").unwrap();
    git(&source, &["add", "file"]);
    git(&source, &["commit", "-qm", "initial"]);
    let url = source.to_str().unwrap().to_owned();

    // A complete clone already at the destination is imported as-is.
    let dest = root.join("dest");
    run(&["clone", "-q", &url, dest.to_str().unwrap()]);
    let repository = clone_repository_with_options(&url, &dest, CloneOptions::default())
        .await
        .unwrap();
    assert_eq!(
        repository.path(),
        crate::display_canonical(dest.canonicalize().unwrap())
    );
    assert_eq!(fs::read_to_string(dest.join("file")).unwrap(), "initial\n");

    // A partial clone (origin set, nothing fetched) is repaired.
    let partial = root.join("partial");
    fs::create_dir(&partial).unwrap();
    git(&partial, &["init", "-q", "-b", "main"]);
    git(&partial, &["remote", "add", "origin", &url]);
    let repository = clone_repository_with_options(&url, &partial, CloneOptions::default())
        .await
        .unwrap();
    assert_eq!(
        repository.path(),
        crate::display_canonical(partial.canonicalize().unwrap())
    );
    assert_eq!(
        fs::read_to_string(partial.join("file")).unwrap(),
        "initial\n"
    );

    // A complete clone of a different repository is left untouched.
    let other = root.join("other");
    fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    git(&other, &["config", "user.name", "Test"]);
    git(&other, &["config", "user.email", "test@example.invalid"]);
    git(&other, &["config", "commit.gpgsign", "false"]);
    fs::write(other.join("other-file"), "other\n").unwrap();
    git(&other, &["add", "other-file"]);
    git(&other, &["commit", "-qm", "other"]);
    assert!(
        clone_repository_with_options(&url, &dest, CloneOptions::default())
            .await
            .is_ok()
    );
    assert!(
        clone_repository_with_options(other.to_str().unwrap(), &dest, CloneOptions::default())
            .await
            .is_err()
    );
    assert_eq!(fs::read_to_string(dest.join("file")).unwrap(), "initial\n");
}

#[test]
fn clone_retry_clears_only_a_lone_partial_git_directory() {
    let fixture = RegistryFixture::new();
    let partial = fixture.directory.join("partial");
    fs::create_dir_all(partial.join(".git/objects")).unwrap();
    assert!(clear_partial_clone(&partial));
    assert!(!partial.exists());

    // Caller files are never removed to make room for a retry.
    let occupied = fixture.directory.join("occupied");
    fs::create_dir_all(occupied.join(".git")).unwrap();
    fs::write(occupied.join("keep.txt"), "keep\n").unwrap();
    assert!(!clear_partial_clone(&occupied));
    assert_eq!(
        fs::read_to_string(occupied.join("keep.txt")).unwrap(),
        "keep\n"
    );

    let plain = fixture.directory.join("plain");
    fs::create_dir(&plain).unwrap();
    fs::write(plain.join("keep.txt"), "keep\n").unwrap();
    assert!(!clear_partial_clone(&plain));
    assert!(plain.join("keep.txt").exists());

    assert!(clear_partial_clone(&fixture.directory.join("missing")));
    let empty = fixture.directory.join("empty");
    fs::create_dir(&empty).unwrap();
    assert!(clear_partial_clone(&empty));
    assert!(empty.is_dir());
}

#[test]
fn clone_retry_only_repeats_connection_failures() {
    let output = |stderr: &str| process::RawOutput {
        code: 128,
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
    };
    assert!(clone_failure_is_retryable(&output(
        "fatal: unable to access 'https://example.com/repo.git/': Failed to connect to example.com port 443 after 20001 ms: Connection timed out"
    )));
    assert!(clone_failure_is_retryable(&output(
        "fatal: unable to access 'https://example.com': Failed to connect to example.com: Host is down"
    )));
    assert!(!clone_failure_is_retryable(&output(
        "fatal: Authentication failed for 'https://example.com/repo'"
    )));
    assert!(!clone_failure_is_retryable(&output(
        "fatal: repository 'https://example.com/nope' not found"
    )));
    assert!(!clone_failure_is_retryable(&output(
        "fatal: something else"
    )));
}
