use std::collections::HashSet;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};
use tokio::fs::{self, File, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    pub removed_temporary: usize,
    pub removed_orphaned: usize,
    pub missing_referenced: usize,
}

pub struct StagedBlob {
    pub file: File,
    pub temporary_path: PathBuf,
    pub relative_path: String,
}

#[derive(Debug, Clone)]
pub struct BlobStore {
    root: PathBuf,
    objects: PathBuf,
    temporary: PathBuf,
}

impl BlobStore {
    pub fn open(root: impl AsRef<Path>) -> io::Result<Self> {
        let root = root.as_ref().to_path_buf();
        let objects = root.join("objects");
        let temporary = root.join("tmp");
        std::fs::create_dir_all(&objects)?;
        std::fs::create_dir_all(&temporary)?;
        Ok(Self {
            root,
            objects,
            temporary,
        })
    }

    pub async fn stage(&self, job_id: &str) -> io::Result<StagedBlob> {
        validate_job_id(job_id)?;
        let temporary_path = self.temporary.join(format!("{job_id}.part"));
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temporary_path)
            .await?;
        Ok(StagedBlob {
            file,
            temporary_path,
            relative_path: format!("objects/{job_id}.pdf"),
        })
    }

    pub async fn publish(&self, staged: StagedBlob) -> io::Result<String> {
        staged.file.sync_all().await?;
        let destination = self.absolute_for_relative(&staged.relative_path)?;
        let relative = staged.relative_path;
        let temporary = staged.temporary_path;
        drop(staged.file);
        if let Err(error) = fs::rename(&temporary, &destination).await {
            remove_if_exists(&temporary).await;
            return Err(error);
        }
        if let Err(error) = sync_directory(self.objects.clone()).await {
            remove_if_exists(&destination).await;
            return Err(error);
        }
        Ok(relative)
    }

    pub async fn remove_temporary(&self, staged: &StagedBlob) {
        remove_if_exists(&staged.temporary_path).await;
    }

    pub async fn remove_relative(&self, relative: &str) {
        match self.absolute_for_relative(relative) {
            Ok(path) => remove_if_exists(&path).await,
            Err(error) => {
                tracing::error!(%error, "refused invalid managed DS-ViRe blob path")
            }
        }
    }

    pub fn reconcile(
        &self,
        referenced: &[String],
        grace: Duration,
        now: SystemTime,
    ) -> io::Result<ReconcileReport> {
        let referenced = referenced.iter().cloned().collect::<HashSet<_>>();
        let mut report = ReconcileReport::default();
        for entry in std::fs::read_dir(&self.temporary)? {
            let entry = entry?;
            if entry.file_type()?.is_file() && is_older_than(&entry.metadata()?, grace, now) {
                std::fs::remove_file(entry.path())?;
                report.removed_temporary += 1;
            }
        }
        for entry in std::fs::read_dir(&self.objects)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let relative = format!("objects/{}", entry.file_name().to_string_lossy());
            if !referenced.contains(&relative) && is_older_than(&entry.metadata()?, grace, now) {
                std::fs::remove_file(entry.path())?;
                report.removed_orphaned += 1;
            }
        }
        for relative in referenced {
            match self.absolute_for_relative(&relative) {
                Ok(path) if !path.is_file() => report.missing_referenced += 1,
                Err(_) => report.missing_referenced += 1,
                _ => {}
            }
        }
        Ok(report)
    }

    pub fn count_missing(&self, referenced: &[String]) -> usize {
        referenced
            .iter()
            .filter(|relative| {
                self.absolute_for_relative(relative)
                    .map_or(true, |path| !path.is_file())
            })
            .count()
    }

    pub async fn open_verified(
        &self,
        relative: &str,
        expected_bytes: i64,
        expected_sha256: &str,
        maximum_bytes: u64,
    ) -> io::Result<VerifiedBlob> {
        let path = self.absolute_for_relative(relative)?;
        let mut file = File::open(path).await?;
        let metadata = file.metadata().await?;
        if !metadata.is_file()
            || metadata.len() > maximum_bytes
            || i64::try_from(metadata.len()).ok() != Some(expected_bytes)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "managed blob size does not match its job record",
            ));
        }
        let mut hasher = Sha256::new();
        let mut buffer = vec![0_u8; 64 * 1_024];
        loop {
            let read = file.read(&mut buffer).await?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        let actual = format!("{:x}", hasher.finalize());
        if actual != expected_sha256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "managed blob digest does not match its job record",
            ));
        }
        file.seek(SeekFrom::Start(0)).await?;
        Ok(VerifiedBlob {
            file,
            length: metadata.len(),
        })
    }

    fn absolute_for_relative(&self, relative: &str) -> io::Result<PathBuf> {
        let path = Path::new(relative);
        let mut components = path.components();
        if components.next() != Some(Component::Normal("objects".as_ref()))
            || components.next().is_none()
            || components.next().is_some()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid managed blob path",
            ));
        }
        Ok(self.root.join(path))
    }
}

#[derive(Debug)]
pub struct VerifiedBlob {
    pub file: File,
    pub length: u64,
}

fn validate_job_id(job_id: &str) -> io::Result<()> {
    if !(8..=128).contains(&job_id.len())
        || !job_id
            .bytes()
            .all(|value| value.is_ascii_alphanumeric() || matches!(value, b'_' | b'-'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid job id",
        ));
    }
    Ok(())
}

fn is_older_than(metadata: &std::fs::Metadata, grace: Duration, now: SystemTime) -> bool {
    metadata
        .modified()
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|age| age >= grace)
}

async fn remove_if_exists(path: &Path) {
    match fs::remove_file(path).await {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "could not clean DS-ViRe blob")
        }
    }
}

#[cfg(unix)]
async fn sync_directory(path: PathBuf) -> io::Result<()> {
    tokio::task::spawn_blocking(move || std::fs::File::open(path)?.sync_all())
        .await
        .map_err(|error| io::Error::other(format!("directory sync task failed: {error}")))?
}

#[cfg(not(unix))]
async fn sync_directory(_path: PathBuf) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tokio::io::AsyncReadExt;

    #[test]
    fn reconciliation_is_age_gated_and_never_removes_referenced_objects() {
        let directory = tempfile::tempdir().unwrap();
        let store = BlobStore::open(directory.path()).unwrap();
        let referenced = store.objects.join("dsv_referenced.pdf");
        let orphan = store.objects.join("dsv_orphan.pdf");
        let temporary = store.temporary.join("dsv_temporary.part");
        std::fs::File::create(&referenced)
            .unwrap()
            .write_all(b"pdf")
            .unwrap();
        std::fs::File::create(&orphan)
            .unwrap()
            .write_all(b"pdf")
            .unwrap();
        std::fs::File::create(&temporary)
            .unwrap()
            .write_all(b"pdf")
            .unwrap();

        let report = store
            .reconcile(
                &["objects/dsv_referenced.pdf".into()],
                Duration::ZERO,
                SystemTime::now(),
            )
            .unwrap();
        assert_eq!(report.removed_orphaned, 1);
        assert_eq!(report.removed_temporary, 1);
        assert_eq!(report.missing_referenced, 0);
        assert!(referenced.is_file());
        assert!(!orphan.exists());
        assert!(!temporary.exists());
    }

    #[test]
    fn invalid_stored_paths_are_counted_missing_not_traversed() {
        let directory = tempfile::tempdir().unwrap();
        let store = BlobStore::open(directory.path()).unwrap();
        let report = store
            .reconcile(
                &["../outside.pdf".into()],
                Duration::ZERO,
                SystemTime::now(),
            )
            .unwrap();
        assert_eq!(report.missing_referenced, 1);
    }

    #[test]
    fn live_missing_count_recovers_after_references_change() {
        let directory = tempfile::tempdir().unwrap();
        let store = BlobStore::open(directory.path()).unwrap();
        let reference = "objects/dsv_live.pdf".to_string();
        assert_eq!(store.count_missing(std::slice::from_ref(&reference)), 1);
        std::fs::write(store.objects.join("dsv_live.pdf"), b"pdf").unwrap();
        assert_eq!(store.count_missing(std::slice::from_ref(&reference)), 0);
        std::fs::remove_file(store.objects.join("dsv_live.pdf")).unwrap();
        assert_eq!(store.count_missing(&[]), 0);
    }

    #[tokio::test]
    async fn verified_open_returns_the_same_rewound_file_that_was_hashed() {
        let directory = tempfile::tempdir().unwrap();
        let store = BlobStore::open(directory.path()).unwrap();
        let payload = b"%PDF-1.7\nverified source";
        std::fs::write(store.objects.join("dsv_verified.pdf"), payload).unwrap();
        let digest = format!("{:x}", Sha256::digest(payload));

        let mut verified = store
            .open_verified(
                "objects/dsv_verified.pdf",
                i64::try_from(payload.len()).unwrap(),
                &digest,
                1_024,
            )
            .await
            .unwrap();
        let mut read_back = Vec::new();
        verified.file.read_to_end(&mut read_back).await.unwrap();
        assert_eq!(verified.length, payload.len() as u64);
        assert_eq!(read_back, payload);
    }

    #[tokio::test]
    async fn verified_open_rejects_size_digest_and_path_mismatches() {
        let directory = tempfile::tempdir().unwrap();
        let store = BlobStore::open(directory.path()).unwrap();
        let payload = b"%PDF-1.7\nsource";
        std::fs::write(store.objects.join("dsv_verified.pdf"), payload).unwrap();
        let digest = format!("{:x}", Sha256::digest(payload));

        let size_error = store
            .open_verified("objects/dsv_verified.pdf", 1, &digest, 1_024)
            .await
            .unwrap_err();
        assert_eq!(size_error.kind(), io::ErrorKind::InvalidData);
        let digest_error = store
            .open_verified(
                "objects/dsv_verified.pdf",
                i64::try_from(payload.len()).unwrap(),
                &"0".repeat(64),
                1_024,
            )
            .await
            .unwrap_err();
        assert_eq!(digest_error.kind(), io::ErrorKind::InvalidData);
        let limit_error = store
            .open_verified(
                "objects/dsv_verified.pdf",
                i64::try_from(payload.len()).unwrap(),
                &digest,
                1,
            )
            .await
            .unwrap_err();
        assert_eq!(limit_error.kind(), io::ErrorKind::InvalidData);
        let path_error = store
            .open_verified("../outside.pdf", 1, &digest, 1_024)
            .await
            .unwrap_err();
        assert_eq!(path_error.kind(), io::ErrorKind::InvalidInput);
    }
}
