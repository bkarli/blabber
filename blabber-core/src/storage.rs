use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use uuid::Uuid;

const BLOBS_DIR: &str = "blobs";
const SPACES_DIR: &str = "spaces";
const META_DIR: &str = "meta";
const INVITE_FILE: &str = "invite.txt";
const READ_STATE_FILE: &str = "read.bin";
const SOUND_EFFECTS_FILE: &str = "sound_effects.bin";
const ROOMS_DIR: &str = "rooms";

/// invite read from disk, still encrypted.
#[derive(Debug)]
pub struct StoredInvite {
    pub space_id: Uuid,
    pub encrypted: Vec<u8>,
}

/// paths and stored invites for one identity.
#[derive(Debug, Clone)]
pub struct NodeStorage {
    blobs_dir: PathBuf,
    spaces_dir: PathBuf,
}

/// turns user supplied display name into file system safe path
pub fn sanitize_path_component(name: &str) -> Option<String> {
    let sanitized: String = name
        .chars()
        .filter(|character| character.is_alphanumeric() || *character == '-' || *character == '_')
        .collect();
    if sanitized.is_empty() {
        None
    } else {
        Some(sanitized)
    }
}

impl NodeStorage {
    pub fn new(data_dir: impl AsRef<Path>, display_name: &str) -> Result<Self> {
        let name = sanitize_path_component(display_name)
            .context("Unable to sanitize path component")?;
        let data_dir = data_dir.as_ref();
        Ok(Self {
            blobs_dir: data_dir.join(BLOBS_DIR).join(&name),
            spaces_dir: data_dir.join(SPACES_DIR).join(&name),
        })
    }

    pub fn blobs_dir(&self) -> &Path {
        &self.blobs_dir
    }

    pub fn spaces_dir(&self) -> &Path {
        &self.spaces_dir
    }

    pub fn space_dir(&self, space_id: Uuid) -> PathBuf {
        self.spaces_dir.join(space_id.to_string())
    }

    pub(crate) fn rooms_dir(&self, space_id: Uuid) -> PathBuf {
        self.space_dir(space_id).join(ROOMS_DIR)
    }

    pub fn read_state_path(&self) -> PathBuf {
        self.spaces_dir.join(READ_STATE_FILE)
    }

    pub fn sound_effects_path(&self) -> PathBuf {
        self.spaces_dir.join(SOUND_EFFECTS_FILE)
    }

    pub fn invite_path(&self, space_id: Uuid) -> PathBuf {
        self.space_dir(space_id).join(META_DIR).join(INVITE_FILE)
    }

    pub async fn save_invite(&self, space_id: Uuid, encrypted: Vec<u8>) -> Result<()> {
        let path = self.invite_path(space_id);
        tokio::task::spawn_blocking(move || {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("creating {}", parent.display()))?;
            }
            atomic_write(&path, &encrypted)
        })
        .await
        .context("invite write task failed")?
    }

    /// reads every stored invite.
    pub async fn load_invites(&self) -> Result<Vec<StoredInvite>> {
        let mut entries = match tokio::fs::read_dir(&self.spaces_dir).await {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => {
                return Err(e).with_context(|| format!("reading {}", self.spaces_dir.display()));
            }
        };

        let mut invites = Vec::new();
        while let Some(entry) = entries
            .next_entry()
            .await
            .with_context(|| format!("scanning {}", self.spaces_dir.display()))?
        {
            let file_name = entry.file_name();
            let Some(space_id) = file_name.to_str().and_then(|name| Uuid::parse_str(name).ok())
            else {
                continue;
            };

            let path = self.invite_path(space_id);
            match tokio::fs::read(&path).await {
                Ok(encrypted) => invites.push(StoredInvite { space_id, encrypted }),
                // not a space directory, or one without an invite: nothing to load.
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
                Err(e) => eprintln!("skipping unreadable invite {}: {e}", path.display()),
            }
        }
        Ok(invites)
    }

    pub async fn remove_space(&self, space_id: Uuid) -> Result<()> {
        remove_dir_if_exists(&self.space_dir(space_id)).await
    }

    pub async fn remove_all(&self) -> Result<()> {
        remove_dir_if_exists(&self.blobs_dir).await?;
        remove_dir_if_exists(&self.spaces_dir).await
    }
}

async fn remove_dir_if_exists(path: &Path) -> Result<()> {
    match tokio::fs::remove_dir_all(path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("removing {}", path.display())),
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let file_name = path
        .file_name()
        .with_context(|| format!("{} no file name", path.display()))?;
    let mut temp_name = OsString::from(".");
    temp_name.push(file_name);
    temp_name.push(format!(".{}.tmp", Uuid::new_v4()));
    let temp_path = path.with_file_name(temp_name);

    let written = write_and_sync(&temp_path, bytes).and_then(|()| {
        std::fs::rename(&temp_path, path)
            .with_context(|| format!("replacing {}", path.display()))
    });
    if let Err(e) = written {
        let _ = std::fs::remove_file(&temp_path);
        return Err(e);
    }

    sync_parent_dir(path)
}

fn write_and_sync(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    let mut file = options
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    file.write_all(bytes)
        .with_context(|| format!("writing {}", path.display()))?;
    file.sync_all()
        .with_context(|| format!("syncing {}", path.display()))
}

/// windows can't open a directory this way, so there the rename is left to the filesystem.
#[cfg(unix)]
fn sync_parent_dir(path: &Path) -> Result<()> {
    // the parent of a bare file name is an empty path, which can't be opened.
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    std::fs::File::open(parent)
        .and_then(|directory| directory.sync_all())
        .with_context(|| format!("syncing {}", parent.display()))
}

#[cfg(not(unix))]
fn sync_parent_dir(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
#[path = "unit_tests/storage.rs"]
mod tests;
