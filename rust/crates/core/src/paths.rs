//! Native directory paths in persistent metadata and RPCs, preserving Unix bytes.
use crate::GitPath;
use anyhow::{Result, bail};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::path::{Component, Path, PathBuf};

/// Lexically normalize `.` and `..` components without resolving symlinks.
pub(crate) fn lexically_normal(path: PathBuf) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let can_pop = matches!(
                    normalized.components().next_back(),
                    Some(Component::Normal(_))
                );
                if can_pop {
                    normalized.pop();
                } else if !normalized.has_root() {
                    normalized.push(component.as_os_str());
                }
            }
            _ => normalized.push(component.as_os_str()),
        }
    }
    normalized
}

/// Resolve a user-supplied host path against the host process directory.
///
/// Repository-independent filesystem operations receive renderer input before
/// a repository has been selected. Ownership of the current-directory base and
/// lexical normalization belongs in the host rather than in a renderer copy of
/// Node's `path` module. This does not resolve symlinks.
pub fn user_host_path(path: GitPath) -> Result<PathBuf> {
    let path = directory_path(path)?;
    let absolute = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()?.join(path)
    };
    Ok(lexically_normal(absolute))
}

/// Compare a requested clone URL with an existing clone's `origin` URL.
///
/// HTTPS, SSH (`ssh://…` and scp-like `git@host:owner/repo`), and the
/// `owner/name` shortcut the clone dialog accepts all denote the same
/// repository once scheme, userinfo, default ports, a trailing slash and
/// a `.git` suffix are normalized. GitHub-style hosts compare paths
/// case-insensitively; other hosts keep path case. Local paths compare
/// literally after trailing-slash trimming.
pub(crate) fn clone_urls_match(requested: &str, remote: &str) -> bool {
    fn normalized(value: &str) -> Option<(String, String)> {
        let value = value.trim().trim_end_matches('/');
        if value.is_empty() {
            return None;
        }
        let (host, path) = if let Some((scheme, rest)) = value.split_once("://") {
            let (authority, path) = rest.split_once('/')?;
            let authority = authority.rsplit('@').next().unwrap_or(authority);
            let default_port = match scheme.to_ascii_lowercase().as_str() {
                "https" => Some("443"),
                "http" => Some("80"),
                "ssh" | "git" => Some("22"),
                _ => None,
            };
            let host = match authority.rsplit_once(':') {
                Some((host, port))
                    if !host.is_empty()
                        && port.bytes().all(|byte| byte.is_ascii_digit())
                        && default_port == Some(port) =>
                {
                    host
                }
                _ => authority,
            };
            (host.to_ascii_lowercase(), path)
        } else if let Some((authority, path)) = value.split_once(':') {
            // scp-like SSH syntax: user@host:owner/repo
            let host = authority.rsplit('@').next().unwrap_or(authority);
            if host.is_empty() || host.contains('/') || !value.contains('@') || path.is_empty() {
                return None;
            }
            (host.to_ascii_lowercase(), path)
        } else if !value.starts_with('/') && !value.starts_with('.') {
            // `owner/name` shortcut entered in the clone dialog.
            ("".to_owned(), value)
        } else {
            return None;
        };
        let path = path.trim_matches('/');
        if path.is_empty() {
            return None;
        }
        let path = match path.rsplit_once('/') {
            Some((dir, name)) => {
                let name = if name.len() > 4 && name[name.len() - 4..].eq_ignore_ascii_case(".git")
                {
                    &name[..name.len() - 4]
                } else {
                    name
                };
                format!("{dir}/{name}")
            }
            None => path.strip_suffix(".git").unwrap_or(path).to_owned(),
        };
        let githubish = host.is_empty()
            || host == "github.com"
            || host.ends_with(".ghe.com")
            || host.ends_with(".githubusercontent.com");
        let path = if githubish {
            path.to_ascii_lowercase()
        } else {
            path
        };
        Some((host, path))
    }

    match (normalized(requested), normalized(remote)) {
        (Some((host_a, path_a)), Some((host_b, path_b))) => {
            path_a == path_b && (host_a == host_b || host_a.is_empty() || host_b.is_empty())
        }
        _ => requested.trim_end_matches('/') == remote.trim_end_matches('/'),
    }
}

async fn git_output_text(path: &Path, arguments: &[&str]) -> Option<String> {
    let output = crate::process::run(path, &crate::args(arguments))
        .await
        .ok()?;
    if output.code != 0 {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Whether `path` is already a complete clone of `url`: its working-tree
/// root is exactly `path`, its `origin` matches `url`, and it has a
/// `HEAD` commit. A subdirectory of some other repository, a repository
/// of a different origin, and a partial clone do not qualify.
pub async fn destination_is_clone_of(path: &Path, url: &str) -> Result<bool> {
    if !path.is_absolute() {
        bail!("clone destination must be absolute");
    }
    let canonical = match tokio::fs::canonicalize(path).await {
        Ok(path) => crate::display_canonical(path),
        Err(_) => return Ok(false),
    };
    let Ok(repository) = crate::Repository::open(&canonical).await else {
        return Ok(false);
    };
    if repository.path() != canonical {
        return Ok(false);
    }
    let Some(origin) = git_output_text(&canonical, &["config", "--get", "remote.origin.url"]).await
    else {
        return Ok(false);
    };
    if !clone_urls_match(url, &origin) {
        return Ok(false);
    }
    Ok(
        git_output_text(&canonical, &["rev-parse", "--verify", "-q", "HEAD"])
            .await
            .is_some(),
    )
}

/// Destination status that recognizes a complete existing clone of `url`
/// so the clone dialog can import it instead of rejecting the folder.
pub async fn clone_destination_status_for_url(
    path: &Path,
    url: Option<&str>,
) -> Result<&'static str> {
    let status = clone_destination_status(path).await?;
    if status == "not_empty"
        && let Some(url) = url
        && destination_is_clone_of(path, url).await.unwrap_or(false)
    {
        return Ok("existing_clone");
    }
    Ok(status)
}

/// Check a directory without requiring a selected repository.
pub async fn directory_exists(path: &Path) -> Result<bool> {
    if !path.is_absolute() {
        bail!("directory path must be absolute");
    }
    Ok(tokio::fs::metadata(path)
        .await
        .is_ok_and(|entry| entry.is_dir()))
}

/// Check whether a path is visible to the process, following symlinks.
pub async fn path_exists(path: &Path) -> Result<bool> {
    if !path.is_absolute() {
        bail!("path must be absolute");
    }
    Ok(tokio::fs::metadata(path).await.is_ok())
}

/// Describe a prospective clone destination for UI validation. This is only
/// a snapshot: Git must still handle changes made after the check.
pub async fn clone_destination_status(path: &Path) -> Result<&'static str> {
    if !path.is_absolute() {
        bail!("clone destination must be absolute");
    }
    match tokio::fs::read_dir(path).await {
        Ok(mut directory) => match directory.next_entry().await {
            Ok(Some(_)) => Ok("not_empty"),
            Ok(None) => Ok("empty"),
            Err(_) => Ok("unreadable"),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // Git can clone through a link to an existing directory, but a
            // dangling link at the destination or any ancestor blocks creation.
            for candidate in path.ancestors() {
                match tokio::fs::symlink_metadata(candidate).await {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        return match tokio::fs::metadata(candidate).await {
                            Ok(_) => Ok("missing"),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                                Ok("dangling_symlink")
                            }
                            Err(_) => Ok("unreadable"),
                        };
                    }
                    Ok(metadata) if !metadata.is_dir() => return Ok("not_directory"),
                    Ok(_) => return Ok("missing"),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => return Ok("unreadable"),
                }
            }
            Ok("missing")
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => Ok("not_directory"),
        Err(_) => Ok("unreadable"),
    }
}

/// Resolve an existing path, or its nearest existing parent for a new target.
pub async fn canonical_mutation_path(path: &Path) -> Result<String> {
    if !path.is_absolute() {
        bail!("path must be absolute");
    }
    let mut current = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        match tokio::fs::canonicalize(&current).await {
            Ok(resolved) => {
                let mut resolved = crate::repository_discovery::display_canonical(resolved);
                for segment in missing.iter().rev() {
                    resolved.push(segment);
                }
                return crate::repository_discovery::normalize(&resolved)
                    .into_os_string()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("resolved path is not UTF-8"));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let normalized = crate::repository_discovery::normalize(&current);
                let raw = current
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("path is not UTF-8"))?;
                let separator =
                    |character| character == '/' || (cfg!(windows) && character == '\\');
                let name = raw
                    .trim_end_matches(separator)
                    .rsplit(separator)
                    .next()
                    .filter(|name| !name.is_empty())
                    .ok_or(error)?;
                missing.push(std::ffi::OsString::from(name));
                current = normalized
                    .parent()
                    .ok_or_else(|| anyhow::anyhow!("path has no existing parent"))?
                    .to_path_buf();
            }
            Err(error) => return Err(error.into()),
        }
    }
}

pub fn directory_path(path: GitPath) -> Result<PathBuf> {
    let value = match path {
        GitPath::Text(value) => value.into(),
        GitPath::Bytes { bytes } => crate::os_from_bytes(&bytes)?,
    };
    let path = PathBuf::from(value);
    if path.as_os_str().is_empty() || path.as_os_str().as_encoded_bytes().contains(&0) {
        bail!("invalid directory path");
    }
    Ok(path)
}
#[derive(Clone)]
struct SavedPath(PathBuf);
impl Serialize for SavedPath {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(value) = self.0.to_str() {
            serializer.serialize_str(value)
        } else {
            GitPath::Bytes {
                bytes: self.0.as_os_str().as_encoded_bytes().to_vec(),
            }
            .serialize(serializer)
        }
    }
}
impl<'de> Deserialize<'de> for SavedPath {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        directory_path(GitPath::deserialize(deserializer)?)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}
pub(crate) mod list {
    use super::*;
    pub fn serialize<S: Serializer>(value: &[PathBuf], s: S) -> Result<S::Ok, S::Error> {
        value
            .iter()
            .cloned()
            .map(SavedPath)
            .collect::<Vec<_>>()
            .serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PathBuf>, D::Error> {
        Ok(Vec::<SavedPath>::deserialize(d)?
            .into_iter()
            .map(|value| value.0)
            .collect())
    }
}
pub(crate) mod optional {
    use super::*;
    pub fn serialize<S: Serializer>(value: &Option<PathBuf>, s: S) -> Result<S::Ok, S::Error> {
        value.clone().map(SavedPath).serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<PathBuf>, D::Error> {
        Ok(Option::<SavedPath>::deserialize(d)?.map(|value| value.0))
    }
}

#[cfg(test)]
mod clone_destination_tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn matches_git_for_dangling_and_valid_symlinks() {
        use std::process::{Command, Stdio};
        let root = std::env::temp_dir().join(format!("desktop-clone-git-{}", uuid::Uuid::new_v4()));
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        std::fs::create_dir(&root).unwrap();
        let _cleanup = Cleanup(root.clone());
        let run = |args: &[&std::ffi::OsStr]| {
            Command::new("git")
                .args(args)
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                .env("HOME", &root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", root.join("no-config"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap()
        };
        let remote = root.join("remote.git");
        assert!(run(&["init".as_ref(), "--bare".as_ref(), remote.as_os_str()]).success());
        let empty = root.join("empty");
        std::fs::create_dir(&empty).unwrap();
        let valid = root.join("valid");
        let dangling = root.join("dangling");
        std::os::unix::fs::symlink(&empty, &valid).unwrap();
        std::os::unix::fs::symlink(root.join("absent"), &dangling).unwrap();
        assert_eq!(clone_destination_status(&valid).await.unwrap(), "empty");
        assert!(run(&["clone".as_ref(), remote.as_os_str(), valid.as_os_str()]).success());
        for destination in [dangling.clone(), dangling.join("child")] {
            assert_eq!(
                clone_destination_status(&destination).await.unwrap(),
                "dangling_symlink"
            );
            assert!(
                !run(&[
                    "clone".as_ref(),
                    remote.as_os_str(),
                    destination.as_os_str()
                ])
                .success()
            );
        }
    }

    #[tokio::test]
    async fn classifies_real_destinations_and_does_not_change_them() {
        let root =
            std::env::temp_dir().join(format!("desktop-clone-status-{}", uuid::Uuid::new_v4()));
        tokio::fs::create_dir(&root).await.unwrap();
        let empty = root.join("empty");
        let file = root.join("file");
        tokio::fs::create_dir(&empty).await.unwrap();
        tokio::fs::write(&file, "original").await.unwrap();
        assert_eq!(
            clone_destination_status(&root.join("missing"))
                .await
                .unwrap(),
            "missing"
        );
        assert_eq!(clone_destination_status(&empty).await.unwrap(), "empty");
        assert_eq!(
            clone_destination_status(&file).await.unwrap(),
            "not_directory"
        );
        assert_eq!(
            clone_destination_status(&file.join("child")).await.unwrap(),
            "not_directory"
        );
        assert_eq!(clone_destination_status(&root).await.unwrap(), "not_empty");
        assert!(
            clone_destination_status(Path::new("relative"))
                .await
                .is_err()
        );
        assert_eq!(tokio::fs::read_to_string(&file).await.unwrap(), "original");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&empty, root.join("link-empty")).unwrap();
            std::os::unix::fs::symlink(&file, root.join("link-file")).unwrap();
            std::os::unix::fs::symlink(root.join("missing"), root.join("dangling")).unwrap();
            assert_eq!(
                clone_destination_status(&root.join("link-empty"))
                    .await
                    .unwrap(),
                "empty"
            );
            assert_eq!(
                clone_destination_status(&root.join("link-file"))
                    .await
                    .unwrap(),
                "not_directory"
            );
            assert_eq!(
                clone_destination_status(&root.join("dangling"))
                    .await
                    .unwrap(),
                "dangling_symlink"
            );
            assert_eq!(
                clone_destination_status(&root.join("dangling/child"))
                    .await
                    .unwrap(),
                "dangling_symlink"
            );
            assert_eq!(
                clone_destination_status(&root.join("link-empty/child"))
                    .await
                    .unwrap(),
                "missing"
            );
            use std::os::unix::fs::PermissionsExt;
            let private = root.join("private");
            tokio::fs::create_dir(&private).await.unwrap();
            tokio::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o0))
                .await
                .unwrap();
            if tokio::fs::read_dir(&private).await.is_err() {
                assert_eq!(
                    clone_destination_status(&private).await.unwrap(),
                    "unreadable"
                );
            }
            tokio::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700))
                .await
                .unwrap();
        }
        tokio::fs::remove_dir_all(root).await.unwrap();
    }
}

#[cfg(test)]
mod user_path_tests {
    use super::{clone_urls_match, lexically_normal, user_host_path};
    use crate::GitPath;
    use std::path::PathBuf;

    #[test]
    fn relative_user_paths_resolve_against_the_host_directory_lexically() {
        let cwd = std::env::current_dir().unwrap();
        let resolved = user_host_path(GitPath::Text("alpha/../beta".into())).unwrap();
        assert_eq!(resolved, lexically_normal(cwd.join("beta")));
    }

    #[test]
    fn relative_user_paths_do_not_escape_above_the_host_root() {
        let cwd = std::env::current_dir().unwrap();
        let resolved =
            user_host_path(GitPath::Text("../".repeat(cwd.components().count() + 4))).unwrap();
        assert!(resolved.is_absolute());
        assert!(resolved.parent().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn absolute_user_paths_are_normalized_without_canonicalization() {
        let resolved = user_host_path(GitPath::Text("/tmp/../alpha".into())).unwrap();
        assert_eq!(resolved, PathBuf::from("/alpha"));
    }

    #[test]
    fn clone_urls_match_across_spellings_of_the_same_repository() {
        for (requested, remote) in [
            (
                "https://github.com/Owner/Repo",
                "https://github.com/owner/repo.git",
            ),
            (
                "https://github.com/owner/repo/",
                "git@github.com:owner/repo.git",
            ),
            ("owner/repo", "https://github.com/owner/repo.git"),
            (
                "ssh://git@github.com/owner/repo.git",
                "https://github.com:443/owner/repo",
            ),
            ("/tmp/source", "/tmp/source/"),
            (
                "https://example.com/Team/Repo",
                "https://example.com/Team/Repo.git",
            ),
        ] {
            assert!(
                clone_urls_match(requested, remote),
                "{requested} should match {remote}"
            );
        }
        for (requested, remote) in [
            (
                "https://github.com/owner/repo",
                "https://github.com/owner/other",
            ),
            (
                "https://github.com/owner/repo",
                "https://gitlab.example.com/owner/repo",
            ),
            (
                "https://example.com/Team/Repo",
                "https://example.com/team/repo",
            ),
            ("/tmp/source", "/tmp/other"),
        ] {
            assert!(
                !clone_urls_match(requested, remote),
                "{requested} must not match {remote}"
            );
        }
    }
}
