//! Discover fetch remotes while preserving their configured URLs exactly.
//! Transport operations separately review whether a URL is safe to contact.
use crate::{Repository, args, process};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

impl Repository {
    pub(crate) async fn safe_fetch_remotes(&self) -> Result<Value> {
        safe_fetch_remotes(&self.path).await
    }

    /// Apply a remote change without returning URLs or Git diagnostics.
    pub(crate) async fn manage_remote(&self, action: ManagedRemoteAction) -> Result<Value> {
        if !action.is_supported() {
            return Ok(json!({"kind":"unsupported"}));
        }
        if let ManagedRemoteAction::EnsureBranchFetch { name, branch } = &action {
            return self.ensure_branch_fetch_mapping(name, branch).await;
        }
        let command = match &action {
            ManagedRemoteAction::Add { name, url } => args(&["remote", "add", "--", name, url]),
            ManagedRemoteAction::SetUrl { name, url } => {
                args(&["remote", "set-url", "--", name, url])
            }
            ManagedRemoteAction::Remove { name } => args(&["remote", "remove", "--", name]),
            ManagedRemoteAction::EnsureBranchFetch { .. } => unreachable!(),
        };
        let output = process::run_remote(&self.path, &command).await?;
        if output.code != 0
            && !(matches!(action, ManagedRemoteAction::Remove { .. }) && output.code == 2)
        {
            bail!("Git remote update failed; inspect the repository configuration before retrying");
        }
        Ok(json!({"kind":"updated"}))
    }

    /// Ensure a branch published to this remote can resolve as a remote-tracking branch.
    ///
    /// `git push --set-upstream` writes only `branch.<name>.remote` and
    /// `branch.<name>.merge`. In a repository cloned with a narrow
    /// `--single-branch` refspec, that is not enough: Git resolves upstreams
    /// through `remote.<remote>.fetch`, so the branch remains unpublished in
    /// Desktop even after the network push succeeds. Add the smallest branch-
    /// specific positive mapping when no existing positive mapping covers it.
    pub(crate) async fn ensure_branch_fetch_mapping(
        &self,
        name: &str,
        branch: &str,
    ) -> Result<Value> {
        anyhow::ensure!(
            self.fetch_remote_names()
                .await?
                .iter()
                .any(|remote| remote == name),
            "Configured remote no longer exists"
        );
        let source = format!("refs/heads/{branch}");
        let destination = format!("refs/remotes/{name}/{branch}");
        let remote_probe = format!("refs/remotes/{name}/desktop-probe");
        for reference in [&source, &destination, &remote_probe] {
            let checked =
                process::run_remote(&self.path, &args(&["check-ref-format", reference])).await?;
            anyhow::ensure!(checked.code == 0, "Invalid publish tracking reference");
        }
        let key = format!("remote.{name}.fetch");
        let configured = process::run_remote(
            &self.path,
            &args(&["config", "--null", "--get-all", "--", &key]),
        )
        .await?;
        anyhow::ensure!(
            matches!(configured.code, 0 | 1),
            "Cannot inspect publish tracking configuration"
        );
        let mut refspecs = Vec::new();
        for value in configured.stdout.split(|byte| *byte == 0) {
            if value.is_empty() {
                continue;
            }
            let value = std::str::from_utf8(value)
                .context("Cannot inspect publish tracking configuration")?;
            refspecs.push(value.to_owned());
        }
        match branch_fetch_mapping(&refspecs, &source, &destination) {
            BranchFetchMapping::Covered => Ok(json!({"kind":"updated"})),
            BranchFetchMapping::Missing => {
                let desired = format!("+{source}:{destination}");
                let output = process::run_remote(
                    &self.path,
                    &args(&["config", "--add", "--", &key, &desired]),
                )
                .await?;
                anyhow::ensure!(
                    output.code == 0,
                    "Git publish tracking configuration update failed"
                );
                Ok(json!({"kind":"updated"}))
            }
            BranchFetchMapping::Conflicting => {
                bail!(
                    "The remote fetch refspec does not map the published branch to its standard tracking branch; inspect the repository configuration"
                )
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BranchFetchMapping {
    Covered,
    Missing,
    Conflicting,
}

fn match_refname_pattern(pattern: &str, value: &str) -> Option<String> {
    let star = pattern.find('*')?;
    let prefix = &pattern[..star];
    let suffix = &pattern[star + 1..];
    if !value.starts_with(prefix)
        || !value.ends_with(suffix)
        || value.len() < prefix.len() + suffix.len()
    {
        return None;
    }
    Some(value[prefix.len()..value.len() - suffix.len()].to_owned())
}

fn expand_refname_pattern(pattern: &str, replacement: &str, value: &str) -> Option<String> {
    let captured = match_refname_pattern(pattern, value)?;
    let star = replacement.find('*')?;
    Some(format!(
        "{}{}{}",
        &replacement[..star],
        captured,
        &replacement[star + 1..]
    ))
}

fn refspec_source_matches(source_pattern: &str, source: &str) -> bool {
    if source_pattern.contains('*') {
        match_refname_pattern(source_pattern, source).is_some()
    } else {
        source_pattern == source
    }
}

fn branch_fetch_mapping(
    refspecs: &[String],
    source: &str,
    expected_destination: &str,
) -> BranchFetchMapping {
    let mut positive = Vec::new();
    for value in refspecs {
        if let Some(negative) = value.strip_prefix('^') {
            let negative = negative.strip_prefix('+').unwrap_or(negative);
            if refspec_source_matches(negative, source) {
                return BranchFetchMapping::Conflicting;
            }
            continue;
        }
        positive.push(value.as_str());
    }

    for value in positive {
        let value = value.strip_prefix('+').unwrap_or(value);
        let Some((source_pattern, destination)) = value.split_once(':') else {
            continue;
        };
        if destination.is_empty() {
            continue;
        }
        let mapped = if source_pattern.contains('*') {
            expand_refname_pattern(source_pattern, destination, source)
        } else if source_pattern == source {
            Some(destination.to_owned())
        } else {
            None
        };
        if let Some(mapped) = mapped {
            return if mapped == expected_destination {
                BranchFetchMapping::Covered
            } else {
                BranchFetchMapping::Conflicting
            };
        }
    }
    BranchFetchMapping::Missing
}

#[derive(Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ManagedRemoteAction {
    Add { name: String, url: String },
    Remove { name: String },
    SetUrl { name: String, url: String },
    EnsureBranchFetch { name: String, branch: String },
}

/// Remote mutation commands pass the name after `--`, so valid Git names such
/// as `--remote` do not need the stricter transport/refschema validation used
/// by fetch and push.
fn validate_managed_remote_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 4096 && !name.contains('\0')
}

impl ManagedRemoteAction {
    pub(crate) fn is_supported(&self) -> bool {
        match self {
            Self::Add { name, url } | Self::SetUrl { name, url } => {
                validate_managed_remote_name(name) && exact_remote_url(url)
            }
            Self::Remove { name } => validate_managed_remote_name(name),
            Self::EnsureBranchFetch { name, branch } => {
                validate_managed_remote_name(name)
                    && !branch.is_empty()
                    && branch.len() <= 4096
                    && !branch.chars().any(char::is_control)
            }
        }
    }
}

impl std::fmt::Debug for ManagedRemoteAction {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Add { name, .. } => formatter
                .debug_struct("Add")
                .field("name", name)
                .field("url", &"<redacted>")
                .finish(),
            Self::SetUrl { name, .. } => formatter
                .debug_struct("SetUrl")
                .field("name", name)
                .field("url", &"<redacted>")
                .finish(),
            Self::Remove { name } => formatter
                .debug_struct("Remove")
                .field("name", name)
                .finish(),
            Self::EnsureBranchFetch { name, branch } => formatter
                .debug_struct("EnsureBranchFetch")
                .field("name", name)
                .field("branch", branch)
                .finish(),
        }
    }
}

/// Discover fetch remotes from an explicit directory, including bare repos.
pub async fn safe_fetch_remotes(path: &Path) -> Result<Value> {
    if !is_repository(path).await? {
        return Ok(json!([]));
    }
    let output = process::run(
        path,
        &args(&["config", "--null", "--get-regexp", "^remote\\..+\\.url$"]),
    )
    .await?;
    if !matches!(output.code, 0 | 1) {
        bail!("Unable to inspect Git remote configuration");
    }
    let Some(mut names) = remote_names(&output.stdout)? else {
        return Ok(Value::Null);
    };
    if !names.cleared.is_empty() {
        match empty_url_clears_previous(path).await? {
            Some(true) => {}
            Some(false) => names.active.extend(names.cleared),
            None => return Ok(Value::Null),
        }
    }
    let mut names = names.active;
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let mut remotes = Vec::with_capacity(names.len());
    for name in names {
        let result = process::run(
            path,
            &args(&[
                "-c",
                "transfer.credentialsInUrl=allow",
                "ls-remote",
                "--get-url",
                "--",
                &name,
            ]),
        )
        .await?;
        if result.code != 0 {
            bail!("Unable to resolve Git remote URL");
        }
        let Some(bytes) = result.stdout.strip_suffix(b"\n") else {
            bail!("Invalid Git remote response");
        };
        let Ok(url) = std::str::from_utf8(bytes) else {
            return Ok(Value::Null);
        };
        if !exact_remote_url(url) {
            return Ok(Value::Null);
        }
        remotes.push(json!({"name":name,"url":url}));
    }
    let result = json!(remotes);
    if serde_json::to_vec(&result)?.len() > 60 * 1024 {
        return Ok(Value::Null);
    }
    Ok(result)
}

/// Ask the actual Git executable whether an empty URL resets earlier URLs.
/// Git releases differ, so a version check would be unreliable for patched
/// distributions. Unique rewrite prefixes make both possible results distinct
/// even when the repository has unrelated URL rewriting rules.
async fn empty_url_clears_previous(path: &Path) -> Result<Option<bool>> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let name = format!("desktop-probe-{id}");
    let source = format!("desktop-probe-source-{id}");
    let previous = format!("desktop-probe-previous-{id}");
    let cleared = format!("desktop-probe-cleared-{id}");
    let initial = format!("remote.{name}.url={source}");
    let empty = format!("remote.{name}.url=");
    let previous_rewrite = format!("url.{previous}.insteadOf={source}");
    let cleared_rewrite = format!("url.{cleared}.insteadOf={name}");
    let result = process::run(
        path,
        &args(&[
            "-c",
            &initial,
            "-c",
            &empty,
            "-c",
            &previous_rewrite,
            "-c",
            &cleared_rewrite,
            "ls-remote",
            "--get-url",
            "--",
            &name,
        ]),
    )
    .await?;
    if result.code != 0 {
        return Ok(None);
    }
    let Some(output) = result.stdout.strip_suffix(b"\n") else {
        return Ok(None);
    };
    Ok(if output == previous.as_bytes() {
        Some(false)
    } else if output == cleared.as_bytes() {
        Some(true)
    } else {
        None
    })
}

async fn is_repository(path: &Path) -> Result<bool> {
    anyhow::ensure!(path.is_absolute(), "repository path must be absolute");
    let discovery = process::repository_discovery(path, &args(&["rev-parse", "--git-dir"])).await?;
    if discovery.code != 0 {
        if discovery.code == 128
            && discovery
                .stderr
                .split(|byte| *byte == b'\n')
                .any(|line| line.starts_with(b"fatal: not a git repository"))
        {
            return Ok(false);
        }
        bail!("Unable to inspect Git repository");
    }
    Ok(true)
}

/// Resolve a named remote without returning credentials or ambiguous URLs.
pub async fn safe_remote_url(path: &Path, name: &str) -> Result<Value> {
    anyhow::ensure!(
        name.len() <= 4096 && !name.contains('\0'),
        "Invalid remote name"
    );
    if !is_repository(path).await? {
        return Ok(json!({"kind":"missing"}));
    }
    let output = process::run(path, &args(&["remote", "get-url", "--", name])).await?;
    if output.code == 2 {
        return Ok(json!({"kind":"missing"}));
    }
    if output.code != 0 {
        bail!("Unable to resolve Git remote URL");
    }
    let bytes = output
        .stdout
        .strip_suffix(b"\n")
        .context("Invalid Git remote response")?;
    let Ok(url) = std::str::from_utf8(bytes) else {
        return Ok(json!({"kind":"unsupported"}));
    };
    if !safe_url(url) {
        return Ok(json!({"kind":"unsupported"}));
    }
    Ok(json!({"kind":"resolved","url":url}))
}

struct RemoteNames {
    active: Vec<String>,
    cleared: Vec<String>,
}

fn remote_names(data: &[u8]) -> Result<Option<RemoteNames>> {
    if data.is_empty() {
        return Ok(Some(RemoteNames {
            active: Vec::new(),
            cleared: Vec::new(),
        }));
    }
    anyhow::ensure!(
        data.last() == Some(&0),
        "Incomplete Git remote configuration"
    );
    let mut names = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut cleared = BTreeSet::new();
    for entry in data
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let separator = entry
            .iter()
            .position(|byte| *byte == b'\n')
            .context("Remote URL configuration is missing a value")?;
        let key = &entry[..separator];
        let name = key
            .strip_prefix(b"remote.")
            .and_then(|key| key.strip_suffix(b".url"))
            .context("Invalid Git remote configuration")?;
        anyhow::ensure!(!name.is_empty(), "Invalid Git remote name");
        if entry[separator + 1..].is_empty() {
            names.remove(name);
            if seen.contains(name) {
                cleared.insert(name);
            }
        } else {
            names.insert(name);
            seen.insert(name);
            cleared.remove(name);
        }
    }
    if names.len() + cleared.len() > 1000 {
        return Ok(None);
    }
    let Some(active) = names
        .into_iter()
        .map(|name| std::str::from_utf8(name).ok().map(str::to_owned))
        .collect()
    else {
        return Ok(None);
    };
    let Some(cleared) = cleared
        .into_iter()
        .map(|name| std::str::from_utf8(name).ok().map(str::to_owned))
        .collect()
    else {
        return Ok(None);
    };
    Ok(Some(RemoteNames { active, cleared }))
}

/// Preserve the exact configured URL for editable settings and display. This
/// representation check does not approve the URL for transport: control
/// NUL is rejected because it cannot be represented in Git configuration,
/// while credentials, queries, fragments, whitespace, local paths and
/// SCP-style forms are kept byte-for-byte as the legacy renderer contract requires.
pub(crate) fn exact_remote_url(value: &str) -> bool {
    !value.is_empty() && value.len() <= 16384 && !value.contains('\0')
}

/// Review whether a URL may be contacted by a typed transport operation.
/// Ambiguous or credential-bearing forms remain unsupported there even though
/// remote discovery preserves them exactly for display and editing.
pub(crate) fn safe_url(value: &str) -> bool {
    if value.is_empty() || value.len() > 16384 {
        return false;
    }
    // Without a colon Git interprets the value as a local filesystem path,
    // including names containing @, ?, # or whitespace/control characters.
    // These are not URL userinfo, queries or fragments; retain them exactly
    // as for ./ and absolute paths.
    if !value.contains(':') {
        return true;
    }
    if value.chars().any(char::is_control) {
        return false;
    }
    // Git accepts an IPv6 literal in brackets in SCP-style remote syntax.
    // Permit only the credential-free or conventional `git@` forms, and parse
    // the literal rather than admitting arbitrary text between brackets.
    let scp = value.strip_prefix("git@").unwrap_or(value);
    if let Some(rest) = scp.strip_prefix('[') {
        let Some((host, path)) = rest.split_once("]:") else {
            return false;
        };
        return host.parse::<std::net::Ipv6Addr>().is_ok()
            && !path.is_empty()
            && !path.contains(['?', '#']);
    }
    if let Some(rest) = value.strip_prefix("git@") {
        let Some((host, path)) = rest.split_once(':') else {
            return false;
        };
        return !host.is_empty()
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
            && !path.is_empty()
            && !path.contains(['?', '#']);
    }
    if value.starts_with('/') || value.starts_with("./") || value.starts_with("../") {
        return true;
    }
    // On Windows Git accepts drive-absolute paths as local remotes. Do not
    // admit drive-relative paths (such as C:repo), which are ambiguous with
    // scp-style remote syntax.
    #[cfg(windows)]
    if matches!(value.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic()) {
        return !value.contains('?');
    }
    // Git also accepts scp-style SSH remotes without an explicit username.
    // Keep usernames restricted to the known `git@` spelling above: an
    // arbitrary username can itself contain a credential. Reject `ext::` and
    // other remote-helper syntax, and avoid ambiguous drive-relative paths.
    if !value.contains("://")
        && value.split_once(':').is_some_and(|(host, path)| {
            host.len() > 1
                && host.as_bytes()[0].is_ascii_alphanumeric()
                && host
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
                && !path.is_empty()
                && !path.starts_with(':')
                && !path.contains(['?', '#'])
        })
    {
        return true;
    }
    let Ok(parsed) = url::Url::parse(value) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https" | "ssh" | "git" | "file")
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !(parsed.username().is_empty()
            || (parsed.scheme() == "ssh" && parsed.username() == "git"))
    {
        return false;
    }
    parsed.scheme() == "file" || parsed.host_str().is_some()
}

#[cfg(test)]
mod tests {
    use super::{ManagedRemoteAction, remote_names, safe_url, validate_managed_remote_name};

    #[test]
    fn debug_output_does_not_include_remote_credentials() {
        let action = ManagedRemoteAction::SetUrl {
            name: "origin".into(),
            url: "https://user:synthetic-secret@example.invalid/repo".into(),
        };
        let debug = format!("{action:?}");
        assert!(!debug.contains("synthetic-secret"));
        assert!(debug.contains("<redacted>"));
    }

    #[test]
    fn managed_remote_validation_preserves_dash_and_dot_names() {
        for name in ["--remote", ".hidden", "origin", "remote with spaces"] {
            assert!(validate_managed_remote_name(name));
        }
        for name in ["", &"x".repeat(4097)] {
            assert!(!validate_managed_remote_name(name));
        }
    }

    #[tokio::test]
    async fn credential_bearing_remote_url_is_preserved_exactly() {
        let root =
            std::env::temp_dir().join(format!("desktop-remote-preflight-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .arg(&root)
                .status()
                .unwrap()
                .success()
        );
        let repository = crate::Repository::open(&root).await.unwrap();
        let value = repository
            .execute(crate::Operation::ManageRemote {
                action: ManagedRemoteAction::Add {
                    name: "origin".into(),
                    url: "https://user:synthetic-secret@example.invalid/repo".into(),
                },
            })
            .await
            .unwrap();
        assert_eq!(value, serde_json::json!({"kind":"updated"}));
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["config", "--local", "--get", "remote.origin.url"])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim_end(),
            "https://user:synthetic-secret@example.invalid/repo"
        );
        assert_eq!(
            super::safe_remote_url(&root, "origin").await.unwrap(),
            serde_json::json!({"kind":"unsupported"})
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn discovers_and_manages_username_free_scp_remotes() {
        let root =
            std::env::temp_dir().join(format!("desktop-scp-remote-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .arg(&root)
                .status()
                .unwrap()
                .success()
        );
        let repository = crate::Repository::open(&root).await.unwrap();
        let url = "desktop-scp-test.invalid:team/repo.git";
        assert_eq!(
            repository
                .execute(crate::Operation::ManageRemote {
                    action: ManagedRemoteAction::Add {
                        name: "origin".into(),
                        url: url.into(),
                    },
                })
                .await
                .unwrap(),
            serde_json::json!({"kind":"updated"})
        );
        assert_eq!(
            super::safe_fetch_remotes(&root).await.unwrap(),
            serde_json::json!([{"name":"origin", "url":url}])
        );
        assert_eq!(
            super::safe_remote_url(&root, "origin").await.unwrap(),
            serde_json::json!({"kind":"resolved", "url":url})
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reviewed_fetch_accepts_username_free_scp_remote() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("desktop-scp-fetch-{}", uuid::Uuid::new_v4()));
        let source = root.join("source");
        let target = root.join("target");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        let git = |dir: &std::path::Path, args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&source, &["init", "-q", "-b", "main"]);
        git(
            &source,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                "initial",
            ],
        );
        git(&target, &["init", "-q"]);
        let ssh = root.join("ssh-fixture");
        std::fs::write(&ssh, "#!/bin/sh\nshift\nexec sh -c \"$1\"\n").unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700)).unwrap();
        git(
            &target,
            &["config", "core.sshCommand", ssh.to_str().unwrap()],
        );
        git(&target, &["config", "ssh.variant", "simple"]);
        let repository = crate::Repository::open(&target).await.unwrap();
        for (name, host) in [
            ("origin", "desktop-scp-test.invalid"),
            ("ipv6", "[::1]"),
            ("ipv6git", "git@[::1]"),
        ] {
            let url = format!("{host}:{}", source.display());
            git(&target, &["remote", "add", name, &url]);
            let discovered = super::safe_remote_url(&target, name).await.unwrap();
            assert_eq!(
                discovered,
                serde_json::json!({"kind":"resolved", "url":url})
            );
            let request: crate::RendererFetchRequest = serde_json::from_value(serde_json::json!({
                "remote":name, "expected_url":url, "recurse_submodules":false,
            }))
            .unwrap();
            let preview = repository
                .execute(crate::Operation::RendererFetchPreview {
                    request: request.clone(),
                })
                .await
                .unwrap();
            let result = repository
                .execute(crate::Operation::RendererFetch {
                    request,
                    basis: preview["basis"].as_str().unwrap().to_owned(),
                })
                .await
                .unwrap();
            assert_eq!(result["code"], 0, "{name}");
            assert_eq!(
                git(
                    &target,
                    &["rev-parse", &format!("refs/remotes/{name}/main")]
                ),
                git(&source, &["rev-parse", "HEAD"])
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tracks_empty_overrides_without_returning_urls() {
        let empty = remote_names(b"").unwrap().unwrap();
        assert!(empty.active.is_empty());
        assert!(empty.cleared.is_empty());
        let cleared = remote_names(b"remote.origin.url\nvalue\0remote.origin.url\n\0")
            .unwrap()
            .unwrap();
        assert!(cleared.active.is_empty());
        assert_eq!(cleared.cleared, vec!["origin"]);
        let multiple =
            remote_names(b"remote.one.url\nvalue\0remote.two.url\nvalue\0remote.one.url\n\0")
                .unwrap()
                .unwrap();
        assert_eq!(multiple.active, vec!["two"]);
        assert_eq!(multiple.cleared, vec!["one"]);
        let reset = remote_names(
            b"remote.origin.url\nvalue\0remote.origin.url\n\0remote.origin.url\nnew\0",
        )
        .unwrap()
        .unwrap();
        assert_eq!(reset.active, vec!["origin"]);
        assert!(reset.cleared.is_empty());
        let empty_only = remote_names(b"remote.origin.url\n\0").unwrap().unwrap();
        assert!(empty_only.active.is_empty());
        assert!(empty_only.cleared.is_empty());
        assert!(remote_names(b"remote.origin.url\0").is_err());
        assert!(remote_names(b"remote.origin.url\nvalue").is_err());
    }

    #[tokio::test]
    async fn lists_trailing_empty_urls_as_the_installed_git_does() {
        let root =
            std::env::temp_dir().join(format!("desktop-remote-empty-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-qm",
            "initial",
        ]);
        let source = root.join("source.git");
        let source = source.to_str().unwrap();
        git(&["init", "--bare", "-q", source]);
        git(&["push", "-q", source, "HEAD:refs/heads/main"]);
        git(&[
            "--git-dir",
            source,
            "symbolic-ref",
            "HEAD",
            "refs/heads/main",
        ]);
        git(&["config", "--add", "remote.cleared.url", source]);
        git(&["config", "--add", "remote.cleared.url", ""]);
        git(&["config", "remote.active.url", "/active"]);
        // A broad rewrite must not make the synthetic capability probe ambiguous.
        git(&["config", "url./rewritten/.insteadOf", "desktop-"]);
        let output = git(&["remote", "-v"]);
        let expects_cleared = output
            .lines()
            .any(|line| line == format!("cleared\t{source} (fetch)"));
        let fetch = std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["fetch", "-q", "--", "cleared"])
            .output()
            .unwrap();
        assert_eq!(fetch.status.success(), expects_cleared);
        let mut expected = vec![serde_json::json!({"name":"active", "url":"/active"})];
        if expects_cleared {
            expected.push(serde_json::json!({"name":"cleared", "url":source}));
        }
        assert_eq!(
            super::safe_fetch_remotes(&root).await.unwrap(),
            serde_json::json!(expected)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn resolves_effective_url_after_empty_reset_and_rewrite() {
        let root =
            std::env::temp_dir().join(format!("desktop-remote-reset-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout)
                .unwrap()
                .trim_end_matches('\n')
                .to_owned()
        };
        git(&["init", "-q"]);
        git(&["config", "--add", "remote.desktop-test.url", "/original"]);
        git(&["config", "--add", "remote.desktop-test.url", ""]);
        git(&["config", "--add", "remote.desktop-test.url", "/replacement"]);
        git(&["config", "url./rewritten.insteadOf", "/replacement"]);
        let expected = git(&["ls-remote", "--get-url", "--", "desktop-test"]);
        let version = git(&["--version"]);
        let version = version
            .strip_prefix("git version ")
            .unwrap()
            .split('.')
            .take(2)
            .filter_map(|part| part.parse::<u32>().ok())
            .collect::<Vec<_>>();
        if version.len() == 2 && (version[0] > 2 || (version[0] == 2 && version[1] >= 56)) {
            assert_eq!(expected, "/rewritten");
        }
        let remotes = super::safe_fetch_remotes(&root).await.unwrap();
        let actual = remotes
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == "desktop-test")
            .unwrap();
        assert_eq!(actual["url"], expected);
        assert_eq!(
            super::safe_remote_url(&root, "desktop-test").await.unwrap()["url"],
            expected
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn exact_remote_representation_preserves_legacy_urls() {
        for value in [
            "https://user:secret@host/repo",
            "https://host/repo?token=secret",
            "https://host/repo#secret",
            "ssh://token@host/repo",
            "token@host:repo",
            "token@[::1]:repo",
            "ext::command",
            "-host:repo",
            "host:repo?token=secret",
            "C:project",
        ] {
            assert!(super::exact_remote_url(value), "{value}");
        }
        for value in ["https://host/repo\nsecret", " \t/path/with spaces\t \r\n"] {
            assert!(super::exact_remote_url(value), "{value}");
        }
        for value in ["", "https://host/repo\0secret", &"x".repeat(16385)] {
            assert!(!super::exact_remote_url(value), "{value}");
        }
    }

    #[test]
    fn rejects_ambiguous_and_credential_bearing_urls() {
        for value in [
            "https://github.com/owner/repo.git",
            "git@github.com:owner/repo.git",
            "github.com:owner/repo.git",
            "ssh-host.example:/srv/repo.git",
            "[::1]:/srv/repo.git",
            "git@[2001:db8::1]:team/repo.git",
            "ssh://git@github.com/owner/repo",
            "/tmp/repo",
            "git@local-repo",
            "local?repo",
            "local#repo",
            "local\tpath with spaces",
            " /path/with spaces\t \r\n",
        ] {
            assert!(safe_url(value), "{value}");
        }
        for value in [
            "https://user:secret@host/repo",
            "https://host/repo?token=secret",
            "https://host/repo#secret",
            "ssh://token@host/repo",
            "token@host:repo",
            "token@[::1]:repo",
            "git@[not-ipv6]:repo",
            "git@[::1]:",
            "git@[::1]:repo?token=secret",
            "ext::command",
            "-host:repo",
            "host:repo?token=secret",
            "C:project",
            "https://host/repo\nsecret",
        ] {
            assert!(!safe_url(value), "{value}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn discovers_and_fetches_bare_local_paths_with_url_punctuation() {
        use std::{fs, path::Path, process::Command};
        let root =
            std::env::temp_dir().join(format!("desktop-local-remotes-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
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
        git(&root, &["init", "-q", "-b", "main"]);
        for (remote, path) in [
            ("at", "git@local"),
            ("query", "local?repo"),
            ("hash", "local#repo"),
        ] {
            let source = root.join(path);
            fs::create_dir(&source).unwrap();
            git(&source, &["init", "-q", "-b", "main"]);
            git(
                &source,
                &[
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "--allow-empty",
                    "-qm",
                    "initial",
                ],
            );
            git(&root, &["remote", "add", remote, path]);
            assert_eq!(git(&root, &["ls-remote", "--get-url", "--", remote]), path);
            git(&root, &["fetch", "--", remote]);
            assert_eq!(
                git(
                    &root,
                    &["rev-parse", &format!("refs/remotes/{remote}/main")]
                ),
                git(&source, &["rev-parse", "HEAD"])
            );
        }
        let remotes = super::safe_fetch_remotes(&root).await.unwrap();
        assert_eq!(
            remotes,
            serde_json::json!([
                {"name":"at", "url":"git@local"},
                {"name":"hash", "url":"local#repo"},
                {"name":"query", "url":"local?repo"}
            ])
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn publish_fetch_mapping_repairs_a_narrow_single_branch_clone() {
        let root =
            std::env::temp_dir().join(format!("desktop-publish-refspec-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["remote", "add", "origin", "/tmp/origin"]);
        git(&[
            "config",
            "--replace-all",
            "remote.origin.fetch",
            "+refs/heads/fixture:refs/remotes/origin/fixture",
        ]);
        let repository = crate::Repository::open(&root).await.unwrap();
        assert_eq!(
            repository
                .execute(crate::Operation::ManageRemote {
                    action: ManagedRemoteAction::EnsureBranchFetch {
                        name: "origin".into(),
                        branch: "main".into(),
                    },
                })
                .await
                .unwrap(),
            serde_json::json!({"kind":"updated"})
        );
        let mappings = git(&["config", "--get-all", "remote.origin.fetch"]);
        assert_eq!(
            mappings,
            "+refs/heads/fixture:refs/remotes/origin/fixture\n+refs/heads/main:refs/remotes/origin/main"
        );
        git(&["config", "branch.main.remote", "origin"]);
        git(&["config", "branch.main.merge", "refs/heads/main"]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-qm",
            "initial",
        ]);
        git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        assert_eq!(
            git(&["rev-parse", "--symbolic-full-name", "main@{upstream}",]),
            "refs/remotes/origin/main"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn publish_fetch_mapping_preserves_standard_wildcard_and_rejects_conflicts() {
        for (refspecs, should_add) in [
            (vec!["+refs/heads/*:refs/remotes/origin/*"], false),
            (vec!["+refs/heads/main:refs/remotes/origin/main"], false),
        ] {
            let root = std::env::temp_dir().join(format!(
                "desktop-publish-refspec-noop-{}",
                uuid::Uuid::new_v4()
            ));
            std::fs::create_dir(&root).unwrap();
            let git = |args: &[&str]| {
                let output = std::process::Command::new("git")
                    .arg("-C")
                    .arg(&root)
                    .args(args)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "git {args:?}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                String::from_utf8(output.stdout).unwrap().trim().to_owned()
            };
            git(&["init", "-q", "-b", "main"]);
            git(&["remote", "add", "origin", "/tmp/origin"]);
            git(&["config", "--unset-all", "remote.origin.fetch"]);
            for refspec in &refspecs {
                git(&["config", "--add", "remote.origin.fetch", refspec]);
            }
            let repository = crate::Repository::open(&root).await.unwrap();
            repository
                .execute(crate::Operation::ManageRemote {
                    action: ManagedRemoteAction::EnsureBranchFetch {
                        name: "origin".into(),
                        branch: "main".into(),
                    },
                })
                .await
                .unwrap();
            assert_eq!(
                git(&["config", "--get-all", "remote.origin.fetch"]),
                refspecs.join("\n"),
                "should_add={should_add}"
            );
            std::fs::remove_dir_all(root).unwrap();
        }

        for refspecs in [
            vec!["+refs/heads/main:refs/remotes/custom/main"],
            vec!["+refs/heads/*:refs/remotes/origin/*", "^refs/heads/main"],
        ] {
            let root = std::env::temp_dir().join(format!(
                "desktop-publish-refspec-conflict-{}",
                uuid::Uuid::new_v4()
            ));
            std::fs::create_dir(&root).unwrap();
            let git = |args: &[&str]| {
                let output = std::process::Command::new("git")
                    .arg("-C")
                    .arg(&root)
                    .args(args)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "git {args:?}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            };
            git(&["init", "-q", "-b", "main"]);
            git(&["remote", "add", "origin", "/tmp/origin"]);
            git(&["config", "--unset-all", "remote.origin.fetch"]);
            for refspec in &refspecs {
                git(&["config", "--add", "remote.origin.fetch", refspec]);
            }
            let before = std::fs::read_to_string(root.join(".git/config")).unwrap();
            let repository = crate::Repository::open(&root).await.unwrap();
            let error = repository
                .execute(crate::Operation::ManageRemote {
                    action: ManagedRemoteAction::EnsureBranchFetch {
                        name: "origin".into(),
                        branch: "main".into(),
                    },
                })
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("does not map the published branch"),
                "{error:#}"
            );
            assert_eq!(
                std::fs::read_to_string(root.join(".git/config")).unwrap(),
                before
            );
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn accepts_drive_absolute_paths_but_not_drive_relative_paths() {
        assert!(safe_url(r"C:\repositories\project.git"));
        assert!(safe_url("d:/repositories/project.git"));
        assert!(safe_url(r"C:\repositories\project#1.git"));
        assert!(!safe_url("C:project"));
        assert!(!safe_url(r"C:\project?token=secret"));
    }
}
