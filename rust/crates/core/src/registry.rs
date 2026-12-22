//! Persistent repository selection, independent of the legacy shell and browser storage.
use crate::{Repository, accounts::StoredAccount, args, process};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct Registry {
    path: PathBuf,
    webview_credentials: Option<PathBuf>,
    // Exact descriptor paths remain valid in cloned registries used by
    // detached blocking operations after the caller is cancelled.
    owned_handles: Option<std::sync::Arc<Vec<std::sync::Arc<fs::File>>>>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SavedRepositories {
    pub version: u32,
    #[serde(with = "crate::paths::optional")]
    pub selected: Option<PathBuf>,
    #[serde(with = "crate::paths::list")]
    pub repositories: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub records: Vec<SavedRepositoryRecord>,
    /// Authoritative publication intents survive removal of a saved record.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) publication_intents: Vec<PublicationIntent>,
    /// Private write-ahead records for selected-account clone publication.
    #[serde(skip)]
    pub(crate) clone_intents: Vec<CloneIntent>,
}

/// Open each private sidecar once, without following its final component, and
/// enforce the bound on that same descriptor even if the pathname is swapped.
fn open_private_sidecar(path: &Path) -> Result<Option<fs::File>> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: inspect the link itself, never its target.
        options.custom_flags(0x0020_0000);
    }
    match options.open(path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => bail!("Cannot safely inspect private registry metadata"),
    }
}

fn read_private_descriptor(file: &fs::File, limit: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let before = file.metadata()?;
    anyhow::ensure!(
        before.is_file() && before.len() <= limit,
        "Invalid private registry metadata"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        anyhow::ensure!(before.nlink() == 1, "Invalid private registry metadata");
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        anyhow::ensure!(
            before.file_attributes() & 0x400 == 0,
            "Invalid private registry metadata"
        );
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    anyhow::ensure!(
        bytes.len() as u64 == before.len()
            && after.len() == before.len()
            && after.modified().ok() == before.modified().ok(),
        "Private registry metadata changed while reading"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        anyhow::ensure!(
            before.dev() == after.dev()
                && before.ino() == after.ino()
                && after.nlink() == 1
                && before.ctime() == after.ctime()
                && before.ctime_nsec() == after.ctime_nsec(),
            "Private registry metadata changed while reading"
        );
    }
    Ok(bytes)
}

fn read_private_sidecar(path: &Path, limit: u64) -> Result<Option<Vec<u8>>> {
    open_private_sidecar(path)?
        .map(|file| read_private_descriptor(&file, limit))
        .transpose()
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CloneIntent {
    pub(crate) id: String,
    pub(crate) phase: String,
    pub(crate) url: String,
    pub(crate) certificate: Option<String>,
    #[serde(with = "record_path")]
    pub(crate) stage: PathBuf,
    #[serde(with = "record_path")]
    pub(crate) destination: PathBuf,
    pub(crate) device: u64,
    pub(crate) inode: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) parent_identity: Option<(u64, u64)>,
    pub(crate) account: StoredAccount,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublicationIntent {
    pub id: String,
    pub repository_id: String,
    /// Canonical common Git directory links related worktrees.
    #[serde(default)]
    pub common_id: String,
    pub record_id: String,
    pub phase: String,
    /// Digest only: user input or credentials never appear in registry output.
    pub destination_hash: String,
    pub remote_id: Option<u64>,
    pub acknowledged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<PublicationIdentity>,
}

/// Private, previously reviewed source and destination; never serialized in public views.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublicationIdentity {
    pub host: String,
    pub owner: String,
    pub name: String,
    pub actor_login: String,
    pub actor_id: u64,
    pub owner_id: u64,
    pub target: crate::AccountTarget,
    pub account_basis: String,
    pub source_fingerprint: String,
}
impl PublicationIdentity {
    pub(crate) fn validate(&self) -> Result<()> {
        crate::github::validate_repository(&format!("{}/{}/{}", self.host, self.owner, self.name))
            .map_err(|_| anyhow::anyhow!("Invalid publication identity"))?;
        anyhow::ensure!(
            self.host == self.host.to_ascii_lowercase()
                && self.host.len() <= 253
                && self.owner.len() <= 256
                && self.name.len() <= 100
                && !self.actor_login.is_empty()
                && self.actor_login.len() <= 256
                && !self.actor_login.starts_with('-')
                && !matches!(self.actor_login.as_str(), "." | "..")
                && self
                    .actor_login
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.[]".contains(&b))
                && [&self.account_basis, &self.source_fingerprint]
                    .iter()
                    .all(|hash| hash.len() == 64
                        && hash
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
                && (1..=9_007_199_254_740_991).contains(&self.actor_id)
                && (1..=9_007_199_254_740_991).contains(&self.owner_id)
                && (!self.owner.eq_ignore_ascii_case(&self.actor_login)
                    || self.owner_id == self.actor_id),
            "Invalid publication identity"
        );
        match &self.target {
            crate::AccountTarget::Effective {} => {}
            crate::AccountTarget::Assigned { host, login } => anyhow::ensure!(
                host.eq_ignore_ascii_case(&self.host)
                    && login.eq_ignore_ascii_case(&self.actor_login),
                "Invalid publication account"
            ),
            crate::AccountTarget::None {} => anyhow::bail!("Invalid publication account"),
        }
        Ok(())
    }
    pub(crate) fn destination_hash(&self) -> Result<String> {
        use sha2::{Digest, Sha256};
        Ok(format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(
                self.host.to_ascii_lowercase(),
                self.owner.to_ascii_lowercase(),
                self.name.to_ascii_lowercase()
            ))?)
        ))
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SavedRepositoryRecord {
    pub id: String,
    #[serde(with = "record_path")]
    pub path: PathBuf,
    pub account: StoredAccount,
}

mod record_path {
    use super::*;
    pub fn serialize<S: serde::Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        match path.to_str() {
            Some(path) => serializer.serialize_str(path),
            None => crate::GitPath::Bytes {
                bytes: path.as_os_str().as_encoded_bytes().to_vec(),
            }
            .serialize(serializer),
        }
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PathBuf, D::Error> {
        crate::directory_path(crate::GitPath::deserialize(deserializer)?)
            .map_err(serde::de::Error::custom)
    }
}

fn legacy_id(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "legacy-{:x}",
        Sha256::digest(path.as_os_str().as_encoded_bytes())
    )
}

impl Registry {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path: std::path::absolute(&path).unwrap_or(path),
            webview_credentials: None,
            owned_handles: None,
        }
    }

    /// Attach the private credential copy from a Linux WebView profile import.
    pub fn with_webview_credentials(mut self, directory: PathBuf) -> Result<Self> {
        anyhow::ensure!(
            cfg!(target_os = "linux"),
            "WebView credential imports require Linux"
        );
        self.webview_credentials = Some(directory);
        Ok(self)
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn with_owned_handles(mut self, handles: Vec<std::sync::Arc<fs::File>>) -> Self {
        self.owned_handles = Some(std::sync::Arc::new(handles));
        self
    }

    /// Credential-free identity for this registry's configuration namespace.
    pub fn namespace_id(&self) -> String {
        use sha2::{Digest, Sha256};
        format!(
            "{:x}",
            Sha256::digest(self.path.as_os_str().as_encoded_bytes())
        )
    }

    pub fn default_path() -> Result<PathBuf> {
        let base = config_directory(|key| std::env::var_os(key))?;
        Ok(base.join("desktop-rs/repositories.json"))
    }

    pub fn read(&self) -> Result<SavedRepositories> {
        let mut data = match fs::read(&self.path) {
            Ok(bytes) => {
                let data: SavedRepositories = serde_json::from_slice(&bytes)
                    .context("read repository registry; existing data was not overwritten")?;
                if data.version != 1 {
                    bail!("unsupported repository registry version {}", data.version);
                }
                data.validate()?;
                data
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => SavedRepositories {
                version: 1,
                ..Default::default()
            },
            Err(error) => return Err(error.into()),
        };
        data.clone_intents = self.read_clone_intents()?;
        data.validate()?;
        Ok(data)
    }

    fn clone_intents_path(&self) -> PathBuf {
        let mut path = self.path.as_os_str().to_os_string();
        path.push(".clone-intents.json");
        path.into()
    }

    fn read_clone_intents(&self) -> Result<Vec<CloneIntent>> {
        let mut records = Vec::new();
        for (path, v2) in [
            (self.clone_intents_path(), false),
            (self.clone_intents_v2_path(), true),
        ] {
            if let Some(value) = read_private_sidecar(&path, 16 * 1024 * 1024)? {
                let entries = serde_json::from_slice::<Vec<CloneIntent>>(&value)
                    .context("Invalid clone recovery ledger")?;
                anyhow::ensure!(entries.len() <= 1000, "Invalid clone recovery ledger");
                anyhow::ensure!(
                    entries
                        .iter()
                        .all(|item| item.parent_identity.is_some() == v2),
                    "Invalid clone recovery ledger version"
                );
                records.extend(entries);
            }
        }
        Ok(records)
    }

    fn clone_intents_v2_path(&self) -> PathBuf {
        let mut path = self.path.as_os_str().to_os_string();
        path.push(".clone-intents-v2.json");
        path.into()
    }

    fn write_clone_intents(&self, previous: &[CloneIntent], next: &[CloneIntent]) -> Result<()> {
        let legacy = |items: &[CloneIntent]| {
            items
                .iter()
                .filter(|item| item.parent_identity.is_none())
                .cloned()
                .collect::<Vec<_>>()
        };
        anyhow::ensure!(
            serde_json::to_vec(&legacy(previous))? == serde_json::to_vec(&legacy(next))?,
            "Older clone recovery records require manual inspection"
        );
        let expected = serde_json::to_vec(
            &previous
                .iter()
                .filter(|item| item.parent_identity.is_some())
                .collect::<Vec<_>>(),
        )?;
        let next_v2 = next
            .iter()
            .filter(|item| item.parent_identity.is_some())
            .cloned()
            .collect::<Vec<_>>();
        anyhow::ensure!(
            serde_json::to_vec_pretty(&next_v2)?.len().saturating_add(1) <= 16 * 1024 * 1024,
            "Clone recovery ledger is full; inspect existing records"
        );
        let path = self.clone_intents_v2_path();
        crate::storage::update(
            &path,
            || match read_private_sidecar(&path, 16 * 1024 * 1024)? {
                Some(bytes) => Ok(serde_json::from_slice::<Vec<CloneIntent>>(&bytes)?),
                None => Ok(Vec::new()),
            },
            |current| {
                anyhow::ensure!(
                    serde_json::to_vec(current)? == expected,
                    "Clone recovery ledger changed"
                );
                *current = next_v2;
                Ok(())
            },
        )?;
        Ok(())
    }

    /// Call with a root returned by Repository::open. Select and deduplicate atomically.
    pub fn add(&self, root: PathBuf, select: bool) -> Result<SavedRepositories> {
        self.update(move |data| {
            let record = data
                .record_for_path(&root)
                .unwrap_or_else(|| SavedRepositoryRecord {
                    id: uuid::Uuid::new_v4().to_string(),
                    path: root.clone(),
                    account: StoredAccount::default(),
                });
            if !data.repositories.contains(&root) {
                data.repositories.push(root.clone());
            }
            data.persist_record(record);
            if select {
                data.selected = Some(root);
            }
            Ok(())
        })
    }

    /// Save a newly cloned root and its verified account together, without
    /// selecting it while checkout is still incomplete.
    fn add_assigned_clone(
        &self,
        root: PathBuf,
        account: StoredAccount,
    ) -> Result<SavedRepositoryRecord> {
        account.validate()?;
        let mut saved = None;
        self.update(|data| {
            anyhow::ensure!(
                data.record_for_path(&root).is_none(),
                "Clone destination is already saved; inspect it before retrying"
            );
            let record = SavedRepositoryRecord {
                id: uuid::Uuid::new_v4().to_string(),
                path: root.clone(),
                account: account.clone(),
            };
            data.repositories.push(root.clone());
            data.persist_record(record.clone());
            saved = Some(record);
            Ok(())
        })?;
        saved.context("Clone account could not be saved")
    }

    /// Persist recovery information before an irreversible directory publish.
    fn begin_clone_intent(&self, intent: CloneIntent) -> Result<()> {
        self.update(|data| {
            anyhow::ensure!(
                data.record_for_path(&intent.destination).is_none(),
                "Clone destination is already saved"
            );
            anyhow::ensure!(
                data.clone_intents
                    .iter()
                    .filter(|saved| saved.parent_identity.is_some())
                    .count()
                    < 1000,
                "Clone recovery ledger is full; inspect existing records"
            );
            anyhow::ensure!(
                !data
                    .clone_intents
                    .iter()
                    .any(|saved| saved.destination == intent.destination),
                "Another clone already needs recovery for this destination"
            );
            data.clone_intents.push(intent.clone());
            Ok(())
        })?;
        Ok(())
    }

    /// Complete a verified publication without changing an unrelated selection.
    fn finish_clone_intent(
        &self,
        intent: &CloneIntent,
        select: bool,
    ) -> Result<SavedRepositoryRecord> {
        // Hash outside the global registry lock; the short locked section
        // checks both the ledger and the destination's directory identity.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let (parent, certificate_path) = pinned_clone_destination(intent)?;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        verify_clone_certificate(&certificate_path, intent)?;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        verify_clone_identity(&intent.destination, intent.device, intent.inode)?;
        let mut completed = None;
        self.update(|data| {
            anyhow::ensure!(
                data.clone_intents
                    .iter()
                    .filter(|saved| saved.destination == intent.destination)
                    .count()
                    == 1,
                "Conflicting clone recovery records require manual inspection"
            );
            let saved = data
                .clone_intents
                .iter()
                .find(|saved| saved.id == intent.id)
                .context("Clone recovery record changed")?;
            anyhow::ensure!(
                saved.phase == "ready"
                    && saved.certificate == intent.certificate
                    && saved.url == intent.url
                    && saved.stage == intent.stage
                    && saved.destination == intent.destination
                    && saved.device == intent.device
                    && saved.inode == intent.inode
                    && saved.parent_identity == intent.parent_identity
                    && serde_json::to_vec(&saved.account)? == serde_json::to_vec(&intent.account)?,
                "Clone recovery record changed"
            );
            #[cfg(any(target_os = "linux", target_os = "android"))]
            {
                let _ = pinned_clone_destination(intent)?;
            }
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            verify_clone_identity(&intent.destination, intent.device, intent.inode)?;
            let record = if let Some(existing) = data.record_for_path(&intent.destination) {
                anyhow::ensure!(
                    existing.id == intent.id
                        && serde_json::to_vec(&existing.account)?
                            == serde_json::to_vec(&saved.account)?,
                    "Clone destination was saved separately; inspect it before retrying"
                );
                existing
            } else {
                anyhow::ensure!(
                    data.record_by_id(&intent.id).is_none(),
                    "Clone identity was saved elsewhere; inspect it before retrying"
                );
                let record = SavedRepositoryRecord {
                    id: intent.id.clone(),
                    path: intent.destination.clone(),
                    account: saved.account.clone(),
                };
                data.repositories.push(record.path.clone());
                data.persist_record(record.clone());
                record
            };
            if select {
                data.selected = Some(record.path.clone());
            }
            completed = Some(record);
            Ok(())
        })?;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        drop(parent);
        let completed = completed.context("Clone publication could not be saved")?;
        // The main registry must be durable before removing the separate
        // journal. If interrupted here, the stable record ID makes replay
        // idempotent and never adopts another repository's account.
        self.update(|data| {
            anyhow::ensure!(
                data.clone_intents
                    .iter()
                    .filter(|saved| saved.destination == intent.destination)
                    .count()
                    == 1,
                "Conflicting clone recovery records require manual inspection"
            );
            let saved = data
                .clone_intents
                .iter()
                .find(|saved| saved.id == intent.id)
                .context("Clone recovery record changed")?;
            let record = data
                .record_by_id(&intent.id)
                .context("Clone publication record changed")?;
            anyhow::ensure!(
                saved.phase == "ready"
                    && saved.certificate == intent.certificate
                    && saved.url == intent.url
                    && saved.stage == intent.stage
                    && saved.destination == intent.destination
                    && saved.device == intent.device
                    && saved.inode == intent.inode
                    && saved.parent_identity == intent.parent_identity
                    && serde_json::to_vec(&saved.account)? == serde_json::to_vec(&intent.account)?
                    && record.path == intent.destination
                    && serde_json::to_vec(&record.account)? == serde_json::to_vec(&intent.account)?,
                "Clone publication record changed"
            );
            data.clone_intents.retain(|saved| saved.id != intent.id);
            Ok(())
        })?;
        Ok(completed)
    }

    fn advance_clone_intent(
        &self,
        intent: &CloneIntent,
        from: &str,
        to: &str,
        certificate: Option<String>,
    ) -> Result<()> {
        anyhow::ensure!(
            matches!(
                (from, to),
                ("downloading", "checkout") | ("checkout", "ready")
            ),
            "Invalid clone recovery transition"
        );
        anyhow::ensure!(
            (to == "ready") == certificate.is_some(),
            "Invalid clone recovery certificate"
        );
        self.update(|data| {
            anyhow::ensure!(
                data.clone_intents
                    .iter()
                    .filter(|saved| saved.destination == intent.destination)
                    .count()
                    == 1,
                "Conflicting clone recovery records require manual inspection"
            );
            let saved = data
                .clone_intents
                .iter_mut()
                .find(|saved| saved.id == intent.id)
                .context("Clone recovery record changed")?;
            anyhow::ensure!(
                saved.phase == from
                    && saved.url == intent.url
                    && saved.stage == intent.stage
                    && saved.destination == intent.destination
                    && saved.device == intent.device
                    && saved.inode == intent.inode
                    && saved.parent_identity == intent.parent_identity
                    && serde_json::to_vec(&saved.account)? == serde_json::to_vec(&intent.account)?,
                "Clone recovery record changed"
            );
            saved.phase = to.into();
            saved.certificate = certificate.clone();
            Ok(())
        })?;
        Ok(())
    }

    fn ensure_uncontested_clone(&self, intent: &CloneIntent) -> Result<()> {
        let state = self.read()?;
        anyhow::ensure!(
            state
                .clone_intents
                .iter()
                .filter(|saved| saved.destination == intent.destination)
                .count()
                == 1,
            "Conflicting clone recovery records require manual inspection"
        );
        Ok(())
    }

    /// Recovery records contain no credential material. They are returned only
    /// on an explicit recovery request, never in the regular repository list.
    pub fn clone_recovery_records(&self) -> Result<serde_json::Value> {
        let state = self.read()?;
        let mut counts = std::collections::HashMap::new();
        for intent in &state.clone_intents {
            *counts.entry(&intent.destination).or_insert(0_usize) += 1;
        }
        let records = state
            .clone_intents
            .iter()
            .map(|intent| {
                let conflicted = counts.get(&intent.destination) != Some(&1);
                let recoverable =
                    !conflicted && intent.parent_identity.is_some() && intent.phase == "ready";
                let mut value = serde_json::to_value(intent)?;
                let object = value
                    .as_object_mut()
                    .context("Invalid clone recovery record")?;
                // Recovery UIs need only the paths and phase. URL, account, file
                // identities and certificates remain private to the journal.
                object.retain(|key, _| {
                    matches!(key.as_str(), "id" | "phase" | "stage" | "destination")
                });
                object.insert("recoverable".into(), serde_json::Value::Bool(recoverable));
                object.insert("conflicted".into(), serde_json::Value::Bool(conflicted));
                Ok(value)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(serde_json::Value::Array(records))
    }

    pub fn select(&self, root: PathBuf) -> Result<SavedRepositories> {
        self.update(move |data| {
            if !data.repositories.contains(&root) {
                bail!("repository is not saved; add it first");
            }
            let record = data
                .record_for_path(&root)
                .context("Repository is not saved")?;
            data.persist_record(record);
            data.selected = Some(root);
            Ok(())
        })
    }

    /// Clear only the current selection; saved repositories and accounts remain.
    pub fn clear_selection(&self) -> Result<SavedRepositories> {
        self.update(|data| {
            data.selected = None;
            Ok(())
        })
    }

    /// Select a previously bound record without recreating a forgotten path.
    pub fn select_record(&self, id: &str, expected_path: &Path) -> Result<SavedRepositoryRecord> {
        let mut selected = None;
        self.update(|data| {
            let record = data
                .record_by_id(id)
                .context("Saved repository changed; select it again")?;
            anyhow::ensure!(
                record.path == expected_path,
                "Saved repository working tree changed; select it again"
            );
            data.persist_record(record.clone());
            data.selected = Some(record.path.clone());
            selected = Some(record);
            Ok(())
        })?;
        selected.context("Saved repository was not selected")
    }

    /// Forget metadata only. Repository contents are never removed.
    pub fn forget(&self, root: &Path) -> Result<SavedRepositories> {
        self.update(|data| {
            data.repositories.retain(|path| path != root);
            data.records.retain(|record| record.path != root);
            if data.selected.as_deref() == Some(root) {
                data.selected = None;
            }
            Ok(())
        })
    }

    /// Exact saved-root lookup; legacy entries are synthesized without writing.
    pub fn record_for_path(&self, path: &Path) -> Result<Option<SavedRepositoryRecord>> {
        Ok(self.read()?.record_for_path(path))
    }

    pub fn record_by_id(&self, id: &str) -> Result<Option<SavedRepositoryRecord>> {
        Ok(self.read()?.record_by_id(id))
    }

    /// Publish an account change only if the saved record and revision still exist.
    pub fn compare_and_replace_account(
        &self,
        id: &str,
        expected_revision: u64,
        account: StoredAccount,
    ) -> Result<SavedRepositoryRecord> {
        anyhow::ensure!(
            account.revision
                == expected_revision
                    .checked_add(1)
                    .context("Account revision overflow")?,
            "Invalid replacement account revision"
        );
        let mut updated = None;
        self.update(|data| {
            let mut record = data
                .record_by_id(id)
                .context("Saved repository changed; select it again")?;
            anyhow::ensure!(
                record.account.revision == expected_revision,
                "Repository account changed; load it again"
            );
            record.account = account;
            data.persist_record(record.clone());
            updated = Some(record);
            Ok(())
        })?;
        updated.context("Saved repository account was not updated")
    }

    /// Move a reviewed saved worktree record without stealing an unrelated
    /// selection or replacing a destination's separately saved identity.
    pub(crate) fn relocate_worktree_record(
        &self,
        source: &SavedRepositoryRecord,
        target: PathBuf,
        follow_current: bool,
    ) -> Result<Option<SavedRepositoryRecord>> {
        let mut moved = None;
        self.update(|data| {
            let Some(mut record) = data.record_by_id(&source.id) else {
                return Ok(());
            };
            anyhow::ensure!(
                record.path == source.path && record.account.revision == source.account.revision,
                "Saved worktree account changed; reload before moving it"
            );
            if target == source.path {
                moved = Some(record);
                return Ok(());
            }
            anyhow::ensure!(
                data.record_for_path(&target).is_none(),
                "The destination already has a saved repository identity"
            );
            for path in &mut data.repositories {
                if *path == source.path {
                    *path = target.clone();
                }
            }
            if follow_current && data.selected.as_deref() == Some(source.path.as_path()) {
                data.selected = Some(target.clone());
            } else if data.selected.as_deref() == Some(source.path.as_path()) {
                data.selected = None;
            }
            record.path = target.clone();
            data.persist_record(record.clone());
            moved = Some(record);
            Ok(())
        })?;
        Ok(moved)
    }

    /// Keep a saved record stable while performing bounded local recovery I/O.
    pub(crate) fn with_record_lock<T>(
        &self,
        id: &str,
        path: &Path,
        work: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let _lock = crate::storage::lock(&self.path)?;
        let record = self
            .read()?
            .record_by_id(id)
            .context("Saved repository changed; select it again")?;
        anyhow::ensure!(
            record.path == path,
            "Saved repository working tree changed; select it again"
        );
        work()
    }

    /// Adopt an existing target record, otherwise relocate the source record intact.
    /// The caller must first verify native Git worktree membership.
    pub fn switch_worktree(
        &self,
        source_id: Option<&str>,
        target: PathBuf,
    ) -> Result<SavedRepositoryRecord> {
        let source = source_id
            .map(|id| {
                self.record_by_id(id)?
                    .context("Saved repository changed; select it again")
            })
            .transpose()?;
        self.switch_worktree_record(source.as_ref(), target)
    }

    pub(crate) fn switch_worktree_record(
        &self,
        source: Option<&SavedRepositoryRecord>,
        target: PathBuf,
    ) -> Result<SavedRepositoryRecord> {
        let mut selected = None;
        self.update(|data| {
            let source = source
                .map(|expected| {
                    let record = data
                        .record_by_id(&expected.id)
                        .context("Saved repository changed; select it again")?;
                    anyhow::ensure!(
                        record.path == expected.path,
                        "Saved repository working tree changed; select it again"
                    );
                    Ok::<_, anyhow::Error>(record)
                })
                .transpose()?;
            let record = if let Some(record) = data.record_for_path(&target) {
                record
            } else if let Some(mut source) = source {
                let previous = source.path.clone();
                source.path = target.clone();
                for path in &mut data.repositories {
                    if *path == previous {
                        *path = target.clone();
                    }
                }
                source
            } else {
                data.repositories.push(target.clone());
                SavedRepositoryRecord {
                    id: uuid::Uuid::new_v4().to_string(),
                    path: target.clone(),
                    account: StoredAccount::default(),
                }
            };
            data.persist_record(record.clone());
            data.selected = Some(target);
            selected = Some(record);
            Ok(())
        })?;
        selected.context("Working tree was not selected")
    }

    fn update(
        &self,
        action: impl FnOnce(&mut SavedRepositories) -> Result<()>,
    ) -> Result<SavedRepositories> {
        crate::storage::update(
            &self.path,
            || self.read(),
            |data| {
                let prior_intents = data.clone_intents.clone();
                action(data)?;
                data.validate()?;
                if serde_json::to_vec(&data.clone_intents)? != serde_json::to_vec(&prior_intents)? {
                    self.write_clone_intents(&prior_intents, &data.clone_intents)?;
                }
                Ok(())
            },
        )
    }
    /// Publication intents live in the private registry, not in an untrusted Git directory.
    /// Use the same lock filename as ordinary updates, but open every file without
    /// following symlinks and replace the registry relative to the checked directory.
    pub(crate) fn publication_store<T>(
        &self,
        repository: &Path,
        git_directory: &Path,
        common_directory: &Path,
        write: bool,
        work: impl FnOnce(&mut SavedRepositories) -> Result<T>,
    ) -> Result<T> {
        use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
        use cap_std::{
            ambient_authority,
            fs::{Dir, OpenOptions},
        };
        use std::io::{Read, Write};
        let parent = self.path.parent().context("Invalid publication registry")?;
        let canonical = parent
            .canonicalize()
            .context("Invalid publication registry")?;
        let worktree = repository.canonicalize().context("Invalid repository")?;
        let git = git_directory
            .canonicalize()
            .context("Invalid Git directory")?;
        let common = common_directory
            .canonicalize()
            .context("Invalid Git common directory")?;
        anyhow::ensure!(
            canonical == parent
                && !canonical.starts_with(&worktree)
                && !canonical.starts_with(&git)
                && !canonical.starts_with(&common),
            "Publication registry must be outside the repository"
        );
        // Resolve every component through an already-open directory, preventing
        // a symlink replacement between validation and opening the registry.
        #[cfg(unix)]
        let dir = {
            use std::path::Component;
            let mut directory = Dir::open_ambient_dir("/", ambient_authority())?;
            for component in parent.components() {
                match component {
                    Component::RootDir => {}
                    Component::Normal(name) => {
                        directory = directory
                            .open_dir_nofollow(name)
                            .map_err(|_| anyhow::anyhow!("Invalid publication registry"))?
                    }
                    _ => anyhow::bail!("Invalid publication registry"),
                }
            }
            use std::os::unix::fs::MetadataExt;
            let metadata = directory.open(".")?.into_std().metadata()?;
            anyhow::ensure!(
                metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o022 == 0,
                "Publication registry directory must be private"
            );
            directory
        };
        #[cfg(not(unix))]
        let dir: Dir = { anyhow::bail!("Publication registry is unavailable on this platform") };
        let file_name = self
            .path
            .file_name()
            .context("Invalid publication registry")?;
        let lock_path = self.path.with_extension("lock");
        let lock_name = lock_path
            .file_name()
            .context("Invalid publication registry")?;
        let mut lock_options = OpenOptions::new();
        lock_options
            .read(true)
            .write(true)
            .follow(FollowSymlinks::No);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            lock_options.custom_flags(libc::O_NONBLOCK);
        }
        let lock = dir.open_with(lock_name, &lock_options)?.into_std();
        anyhow::ensure!(
            lock.metadata()?.is_file(),
            "Invalid publication registry lock"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            anyhow::ensure!(
                lock.metadata()?.nlink() == 1
                    && lock.metadata()?.uid() == unsafe { libc::geteuid() }
                    && lock.metadata()?.mode() & 0o077 == 0,
                "Invalid publication registry lock"
            );
        }
        loop {
            crate::cancellation::Cancellation::current().check()?;
            match lock.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) => {
                    std::thread::sleep(std::time::Duration::from_millis(10))
                }
                Err(std::fs::TryLockError::Error(_)) => {
                    anyhow::bail!("Cannot lock publication registry")
                }
            }
        }
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let mut file = dir.open_with(file_name, &options)?.into_std();
        let metadata = file.metadata()?;
        anyhow::ensure!(metadata.is_file(), "Invalid publication registry");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            anyhow::ensure!(
                metadata.nlink() == 1
                    && metadata.uid() == unsafe { libc::geteuid() }
                    && metadata.mode() & 0o077 == 0,
                "Publication registry must be private"
            );
        }
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take(16 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        anyhow::ensure!(
            bytes.len() <= 16 * 1024 * 1024,
            "Publication registry is too large"
        );
        let mut data: SavedRepositories = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("Invalid publication registry"))?;
        anyhow::ensure!(data.version == 1, "Invalid publication registry");
        data.validate()?;
        let result = work(&mut data)?;
        if write {
            data.validate()?;
            let encoded = serde_json::to_vec_pretty(&data)?;
            anyhow::ensure!(
                encoded.len() <= 16 * 1024 * 1024,
                "Publication registry is too large"
            );
            let tmp = format!(".publication-{}.tmp", uuid::Uuid::new_v4());
            let mut options = OpenOptions::new();
            options
                .write(true)
                .create_new(true)
                .follow(FollowSymlinks::No);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.mode(0o600).custom_flags(libc::O_NONBLOCK);
            }
            let saved = (|| -> Result<()> {
                let mut output = dir.open_with(&tmp, &options)?;
                output.write_all(&encoded)?;
                output.write_all(b"\n")?;
                output.sync_all()?;
                dir.rename(&tmp, &dir, file_name)?;
                dir.open(".")?.into_std().sync_all()?;
                Ok(())
            })();
            if saved.is_err() {
                let _ = dir.remove_file(&tmp);
            }
            saved.map_err(|_| anyhow::anyhow!("Cannot persist publication registry"))?;
        }
        Ok(result)
    }

    pub(crate) fn publication_record_matches(
        data: &SavedRepositories,
        id: &str,
        path: &Path,
    ) -> bool {
        data.record_by_id(id)
            .is_some_and(|record| record.path == path)
    }

    pub fn preferences(&self) -> crate::PreferencesStore {
        crate::PreferencesStore::new(self.path.with_extension("preferences.json"))
    }

    /// Open the secret store scoped to this registry's configuration namespace.
    pub fn secret_store(&self) -> Result<crate::SecretStore> {
        let directory = self
            .path
            .parent()
            .context("repository registry path has no parent")?;
        let mut store = crate::SecretStore::open(&directory.join("secrets"))?;
        if let Some(directory) = &self.webview_credentials {
            store.attach_webview_import(directory);
        }
        Ok(store)
    }
}

#[cfg(unix)]
fn verify_clone_identity(path: &Path, device: u64, inode: u64) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::symlink_metadata(path).context("Clone destination cannot be inspected")?;
    anyhow::ensure!(
        metadata.file_type().is_dir() && metadata.dev() == device && metadata.ino() == inode,
        "Clone destination changed; inspect it before recovery"
    );
    Ok(())
}

fn clone_certificate(path: &Path) -> Result<String> {
    Ok(crate::renderer_worktree::removal_tree_certificate(path)?
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn verify_clone_certificate(path: &Path, intent: &CloneIntent) -> Result<()> {
    let expected = intent
        .certificate
        .as_deref()
        .context("Clone recovery certificate is missing")?;
    anyhow::ensure!(
        clone_certificate(path)? == expected,
        "Clone contents changed; inspect the staging directory before recovery"
    );
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn pinned_clone_directory(handle: &fs::File, proc_root: &Path) -> Result<PathBuf> {
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    let expected = handle.metadata()?;
    anyhow::ensure!(expected.is_dir(), "Clone staging path is not a directory");
    let path = proc_root
        .join(std::process::id().to_string())
        .join("fd")
        .join(handle.as_raw_fd().to_string());
    let actual = fs::metadata(&path)
        .context("Selected-account clone requires an accessible process descriptor filesystem")?;
    anyhow::ensure!(
        actual.is_dir() && actual.dev() == expected.dev() && actual.ino() == expected.ino(),
        "Cannot safely pin clone staging directory"
    );
    Ok(path)
}
/// Walk an already-canonical parent without ever following a substituted link.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn open_clone_parent(path: &Path) -> Result<fs::File> {
    use std::os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    };
    use std::path::Component;
    anyhow::ensure!(path.is_absolute(), "Clone parent must be absolute");
    let mut directory = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open("/")?;
    let mut expected = PathBuf::from("/");
    for component in path.components() {
        let Component::Normal(name) = component else {
            anyhow::ensure!(
                matches!(component, Component::RootDir),
                "Invalid clone parent component"
            );
            continue;
        };
        let name =
            std::ffi::CString::new(name.as_bytes()).context("Invalid clone parent component")?;
        let fd = unsafe {
            libc::openat(
                directory.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error()).context("Cannot safely open clone parent");
        }
        directory = unsafe { fs::File::from_raw_fd(fd) };
        expected.push(std::ffi::OsStr::from_bytes(name.as_bytes()));
        let pinned = pinned_clone_directory(&directory, Path::new("/proc"))?;
        anyhow::ensure!(
            fs::canonicalize(&pinned)? == expected,
            "Clone parent changed while opening directories"
        );
    }
    Ok(directory)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn canonical_clone_destination(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()?.join(path)
    };
    let name = absolute
        .file_name()
        .context("destination needs a directory name")?;
    let parent = absolute
        .parent()
        .context("destination needs a parent directory")?
        .canonicalize()
        .context("Selected-account clone requires an existing destination parent")?;
    Ok(parent.join(name))
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn ensure_clone_destination_outside_sensitive_home(destination: &Path, home: &Path) -> Result<()> {
    anyhow::ensure!(
        destination != home
            && ![".ssh", ".gnupg", ".config", ".gitconfig"]
                .iter()
                .any(|name| {
                    let path = home.join(name);
                    destination.starts_with(&path)
                        || fs::canonicalize(&path)
                            .is_ok_and(|resolved| destination.starts_with(resolved))
                }),
        "Clone destination targets a sensitive system location"
    );
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn revalidate_clone_parent(handle: &fs::File, expected: &Path, home: &Path) -> Result<()> {
    let pinned = pinned_clone_directory(handle, Path::new("/proc"))?;
    let actual = fs::canonicalize(pinned).context("Clone parent is unavailable")?;
    anyhow::ensure!(
        actual == expected,
        "Clone parent changed during account verification"
    );
    ensure_clone_destination_outside_sensitive_home(&actual.join(".desktop-clone-check"), home)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn pinned_clone_destination(intent: &CloneIntent) -> Result<(fs::File, PathBuf)> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let parent_path = intent
        .destination
        .parent()
        .context("Invalid clone destination")?;
    let parent = open_clone_parent(parent_path)?;
    let metadata = parent.metadata()?;
    anyhow::ensure!(
        Some((metadata.dev(), metadata.ino())) == intent.parent_identity,
        "Clone destination parent changed; inspect it before recovery"
    );
    let path = pinned_clone_directory(&parent, Path::new("/proc"))?.join(
        intent
            .destination
            .file_name()
            .context("Invalid clone destination")?,
    );
    let child = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)?;
    let metadata = child.metadata()?;
    anyhow::ensure!(
        (metadata.dev(), metadata.ino()) == (intent.device, intent.inode),
        "Published clone directory changed"
    );
    Ok((parent, path))
}

/// Publish or resume publication of an owned staging directory without ever
/// replacing an existing destination. The source and target parents remain
/// pinned by directory handles across the rename and identity check.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn publish_clone_intent(registry: &Registry, intent: &CloneIntent) -> Result<()> {
    publish_clone_intent_before_rename(registry, intent, || Ok(()), || Ok(()))
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn publish_clone_intent_before_rename(
    registry: &Registry,
    intent: &CloneIntent,
    before_lock: impl FnOnce() -> Result<()>,
    after_recheck: impl FnOnce() -> Result<()>,
) -> Result<()> {
    use cap_std::fs::Dir;
    use std::os::unix::fs::MetadataExt;
    use std::{
        ffi::{CString, OsStr},
        os::{fd::AsRawFd, unix::ffi::OsStrExt},
    };
    #[allow(clippy::unnecessary_cast)] // libc field widths differ on 32-bit targets.
    fn identity(directory: &Dir, name: &OsStr) -> Result<Option<(u64, u64)>> {
        let name = CString::new(name.as_bytes()).context("Invalid clone path")?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // The dirfd and C string remain valid throughout this non-following stat.
        let result = unsafe {
            libc::fstatat(
                directory.as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if result != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::NotFound {
                return Ok(None);
            }
            return Err(error).context("Cannot inspect clone publication");
        }
        // fstatat initialized the structure on success.
        let stat = unsafe { stat.assume_init() };
        anyhow::ensure!(
            stat.st_mode & libc::S_IFMT == libc::S_IFDIR,
            "Clone publication path is not a directory"
        );
        Ok(Some((stat.st_dev as u64, stat.st_ino as u64)))
    }
    anyhow::ensure!(
        intent.phase == "ready",
        "Clone is not ready for publication; inspect the staging directory"
    );
    let source_parent = intent
        .stage
        .parent()
        .context("Invalid clone staging path")?;
    let target_parent = intent
        .destination
        .parent()
        .context("Invalid clone destination")?;
    let source_name = intent
        .stage
        .file_name()
        .context("Invalid clone staging name")?;
    let target_name = intent
        .destination
        .file_name()
        .context("Invalid clone destination name")?;
    let expected_parent = intent
        .parent_identity
        .context("Older clone recovery requires manual inspection")?;
    let target_handle =
        open_clone_parent(target_parent).context("Clone destination directory is unavailable")?;
    let metadata = target_handle.metadata()?;
    anyhow::ensure!(
        (metadata.dev(), metadata.ino()) == expected_parent,
        "Clone destination parent changed; inspect it before recovery"
    );
    let source_handle =
        open_clone_parent(source_parent).context("Clone staging directory is unavailable")?;
    let source_dir = Dir::from_std_file(source_handle);
    let target_dir = Dir::from_std_file(target_handle);
    let expected = (intent.device, intent.inode);
    if let Some(actual) = identity(&source_dir, source_name)? {
        anyhow::ensure!(
            actual == expected,
            "Clone staging directory changed; inspect it before recovery"
        );
        let pinned_source = PathBuf::from(format!(
            "/proc/{}/fd/{}",
            std::process::id(),
            source_dir.as_raw_fd()
        ))
        .join(source_name);
        verify_clone_certificate(&pinned_source, intent)?;
        anyhow::ensure!(
            identity(&source_dir, source_name)? == Some(expected),
            "Clone staging directory changed during review"
        );
        before_lock()?;
        // Legacy writers use this same lock. Keep it through the short
        // identity check and rename, never through the tree scan above.
        let lock = crate::storage::lock(&registry.path)?;
        let state = registry.read()?;
        anyhow::ensure!(
            state
                .clone_intents
                .iter()
                .filter(|saved| saved.destination == intent.destination)
                .count()
                == 1,
            "Conflicting clone recovery records require manual inspection"
        );
        let saved = state
            .clone_intents
            .iter()
            .find(|saved| saved.id == intent.id)
            .context("Clone recovery record changed")?;
        anyhow::ensure!(
            saved.phase == "ready"
                && saved.certificate == intent.certificate
                && saved.url == intent.url
                && saved.stage == intent.stage
                && saved.destination == intent.destination
                && saved.device == intent.device
                && saved.inode == intent.inode
                && saved.parent_identity == intent.parent_identity
                && serde_json::to_vec(&saved.account)? == serde_json::to_vec(&intent.account)?,
            "Clone recovery record changed"
        );
        anyhow::ensure!(
            identity(&source_dir, source_name)? == Some(expected),
            "Clone staging directory changed during review"
        );
        after_recheck()?;
        crate::cancellation::Cancellation::current().check()?;
        let source = CString::new(source_name.as_bytes()).context("Invalid clone staging name")?;
        let target =
            CString::new(target_name.as_bytes()).context("Invalid clone destination name")?;
        // Both names are single path components and both parent FDs remain live.
        let result = unsafe {
            libc::renameat2(
                source_dir.as_raw_fd(),
                source.as_ptr(),
                target_dir.as_raw_fd(),
                target.as_ptr(),
                libc::RENAME_NOREPLACE as _,
            )
        };
        if result != 0 {
            return Err(std::io::Error::last_os_error())
                .context("Clone destination cannot be published without replacing existing data");
        }
        drop(lock);
        source_dir.open(".")?.into_std().sync_all()?;
        target_dir.open(".")?.into_std().sync_all()?;
    }
    anyhow::ensure!(
        identity(&target_dir, target_name)? == Some(expected),
        "Published clone differs from the reviewed staging directory"
    );
    verify_clone_identity(&intent.destination, intent.device, intent.inode)?;
    let pinned_target = PathBuf::from(format!(
        "/proc/{}/fd/{}",
        std::process::id(),
        target_dir.as_raw_fd()
    ))
    .join(target_name);
    verify_clone_certificate(&pinned_target, intent)
}

#[cfg(not(unix))]
fn verify_clone_identity(_path: &Path, _device: u64, _inode: u64) -> Result<()> {
    bail!("Clone recovery is unavailable on this platform")
}

/// Initialize a new working tree without reinitializing an existing repository.
pub async fn initialize(path: &Path) -> Result<Repository> {
    let destination = prepare_destination(path)?;
    let parent = destination
        .parent()
        .context("repository needs a parent directory")?;
    let policy = process::run(parent, &args(&["config", "--get", "init.defaultbranch"])).await?;
    if !matches!(policy.code, 0 | 1) {
        bail!("{}", policy.text().stderr);
    }
    let mut command = args(&["init"]);
    if policy.code == 1 {
        command.push("--initial-branch=main".into());
    }
    command.push("--".into());
    command.push(destination.as_os_str().to_owned());
    let output = process::run(parent, &command).await?;
    if output.code != 0 {
        bail!("{}", output.text().stderr);
    }
    Repository::open(&destination).await
}

/// Initialize the directory chosen in Desktop without selecting or registering it.
pub async fn initialize_desktop_repository(path: &Path, branch: &str) -> Result<()> {
    anyhow::ensure!(path.is_absolute(), "repository path must be absolute");
    anyhow::ensure!(
        path.file_name().is_some(),
        "repository path must name a directory"
    );
    anyhow::ensure!(
        !branch.is_empty() && branch.len() <= 4096 && !branch.contains("@{"),
        "invalid default branch"
    );
    let check = process::initialization_command(
        &std::env::current_dir()?,
        &args(&["check-ref-format", &format!("refs/heads/{branch}")]),
    )
    .await?;
    anyhow::ensure!(check.code == 0, "invalid default branch");
    let requested = path.to_owned();
    let directory = crate::cancellation::blocking(move || {
        fs::create_dir_all(&requested)?;
        Ok(requested.canonicalize()?)
    })
    .await?;
    anyhow::ensure!(
        directory.parent().is_some(),
        "filesystem root cannot be initialized here"
    );
    let bare =
        process::initialization_command(&directory, &args(&["rev-parse", "--is-bare-repository"]))
            .await?;
    anyhow::ensure!(
        matches!(bare.code, 0 | 128),
        "Unable to inspect repository destination"
    );
    anyhow::ensure!(
        bare.code != 0
            || !String::from_utf8_lossy(&bare.stdout)
                .trim()
                .eq_ignore_ascii_case("true"),
        "Destination is already a bare repository"
    );
    let git_directory = directory.join(".git");
    crate::cancellation::blocking(move || {
        fs::create_dir(&git_directory)
            .context("Destination already has a Git directory or cannot be initialized")?;
        Ok(())
    })
    .await?;
    let setting = format!("init.defaultBranch={branch}");
    let output =
        process::initialization_command(&directory, &args(&["-c", &setting, "init"])).await?;
    anyhow::ensure!(
        output.code == 0,
        "Repository initialization failed; inspect the destination before retrying"
    );
    Ok(())
}

mod clone;
mod saved_repositories;
pub(crate) use clone::clone_failure_message;
use clone::config_directory;
use clone::prepare_destination;
pub use clone::{
    CloneAccount, CloneOptions, clone_repository, clone_repository_selected,
    clone_repository_with_options, recover_selected_clone, recover_selected_clone_with_staging,
};
#[cfg(test)]
use clone::{
    canonical_clone_candidate, clear_partial_clone, clone_failure_is_retryable,
    ensure_ordinary_clone_destination,
};
#[cfg(all(test, any(target_os = "linux", target_os = "android")))]
use clone::{
    clone_repository_selected_unavailable_implementation,
    recover_selected_clone_unavailable_implementation,
};

#[cfg(test)]
mod tests;
