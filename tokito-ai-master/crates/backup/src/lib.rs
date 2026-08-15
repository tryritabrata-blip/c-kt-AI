//! Fail-closed backup and restore for the single-host Tokito Cloud data root.
//!
//! SQLite databases are copied through SQLite's online backup API, never by
//! copying a live database/WAL pair. Blob trees are copied without following
//! symlinks. Restore validates the entire archive in a sibling staging
//! directory and atomically renames it into a destination that must not exist.

use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use rusqlite::{backup::Backup, Connection};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use tar::{Archive, Builder, EntryType, Header};
use thiserror::Error;

const FORMAT: &str = "tokito-ai-backup.v1";
const MANIFEST: &str = "manifest.json";
const DATA_PREFIX: &str = "data";
const SQLITE_FILES: &[&str] = &[
    "waitlist.sqlite",
    "tokito-ai.sqlite",
    "companion.sqlite",
    "generated.sqlite",
    "dsvire-jobs.sqlite3",
];
const BLOB_TREES: &[(&str, &str)] = &[
    ("companion_artifacts", "companion_artifacts"),
    ("dsvire-uploads/objects", "dsvire-uploads/objects"),
];

#[derive(Debug, Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("manifest error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("backup refused: {0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileRecord {
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub format: String,
    pub created_unix_seconds: u64,
    pub files: BTreeMap<String, FileRecord>,
}

pub fn create(data_dir: &Path, archive_path: &Path) -> Result<Manifest, Error> {
    if !data_dir.is_dir() {
        return Err(Error::Invalid(format!(
            "data directory does not exist: {}",
            data_dir.display()
        )));
    }
    if archive_path.exists() {
        return Err(Error::Invalid(format!(
            "archive already exists: {}",
            archive_path.display()
        )));
    }
    let stage = tempfile::tempdir()?;
    let staged_data = stage.path().join(DATA_PREFIX);
    fs::create_dir(&staged_data)?;

    for name in SQLITE_FILES {
        let source = data_dir.join(name);
        if source.exists() {
            snapshot_sqlite(&source, &staged_data.join(name))?;
        }
    }
    for (source_name, destination_name) in BLOB_TREES {
        let source = data_dir.join(source_name);
        if source.exists() {
            let destination = staged_data.join(destination_name);
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)?;
            }
            copy_tree(&source, &destination)?;
        }
    }

    verify_application_consistency(&staged_data)?;
    let files = collect_records(stage.path())?;
    if files.is_empty() {
        return Err(Error::Invalid("no durable state was found".into()));
    }
    let manifest = Manifest {
        format: FORMAT.into(),
        created_unix_seconds: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Invalid("system clock predates Unix epoch".into()))?
            .as_secs(),
        files,
    };

    let parent = archive_path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let temporary = tempfile::NamedTempFile::new_in(parent)?;
    write_archive(stage.path(), &manifest, temporary.as_file())?;
    temporary
        .persist_noclobber(archive_path)
        .map_err(|error| Error::Io(error.error))?;
    Ok(manifest)
}

pub fn verify(archive_path: &Path) -> Result<Manifest, Error> {
    let stage = tempfile::tempdir()?;
    let manifest = extract_verified(archive_path, stage.path())?;
    verify_application_consistency(&stage.path().join(DATA_PREFIX))?;
    Ok(manifest)
}

pub fn restore(archive_path: &Path, destination: &Path) -> Result<Manifest, Error> {
    if destination.exists() {
        return Err(Error::Invalid(format!(
            "restore destination must not exist: {}",
            destination.display()
        )));
    }
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let stage = tempfile::Builder::new()
        .prefix(".tokito-restore-")
        .tempdir_in(parent)?;
    let manifest = extract_verified(archive_path, stage.path())?;
    verify_application_consistency(&stage.path().join(DATA_PREFIX))?;
    let staged_data = stage.path().join(DATA_PREFIX);
    fs::rename(&staged_data, destination)?;
    Ok(manifest)
}

fn snapshot_sqlite(source: &Path, destination: &Path) -> Result<(), Error> {
    let destination_path = destination.to_path_buf();
    let source = Connection::open_with_flags(
        source,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| {
        Error::Invalid(format!(
            "cannot open SQLite source {} (a live WAL volume must not be mounted read-only): {error}",
            source.display()
        ))
    })?;
    source.busy_timeout(std::time::Duration::from_secs(30))?;
    let mut destination = Connection::open(destination)?;
    let backup = Backup::new(&source, &mut destination)?;
    backup.run_to_completion(256, std::time::Duration::from_millis(25), None)?;
    drop(backup);
    quick_check(&destination)?;
    destination.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
    destination.pragma_update(None, "journal_mode", "DELETE")?;
    drop(destination);
    for suffix in ["-wal", "-shm"] {
        let sidecar = PathBuf::from(format!("{}{}", destination_path.display(), suffix));
        match fs::remove_file(sidecar) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn quick_check(connection: &Connection) -> Result<(), Error> {
    let result: String = connection.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if result != "ok" {
        return Err(Error::Invalid(format!(
            "SQLite quick_check failed: {result}"
        )));
    }
    Ok(())
}

fn copy_tree(source: &Path, destination: &Path) -> Result<(), Error> {
    let metadata = fs::symlink_metadata(source)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(Error::Invalid(format!(
            "managed blob root is not a real directory: {}",
            source.display()
        )));
    }
    fs::create_dir(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let metadata = fs::symlink_metadata(entry.path())?;
        let target = destination.join(entry.file_name());
        if metadata.file_type().is_symlink() {
            return Err(Error::Invalid(format!(
                "symlink found in managed blob tree: {}",
                entry.path().display()
            )));
        } else if metadata.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if metadata.is_file() {
            copy_file_verified(&entry.path(), &target)?;
        } else {
            return Err(Error::Invalid(format!(
                "unsupported entry in managed blob tree: {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

fn copy_file_verified(source: &Path, destination: &Path) -> Result<(), Error> {
    let before = fs::metadata(source)?;
    fs::copy(source, destination)?;
    let after = fs::metadata(source)?;
    if before.len() != after.len() || before.modified()? != after.modified()? {
        return Err(Error::Invalid(format!(
            "file changed while it was backed up: {}",
            source.display()
        )));
    }
    Ok(())
}

fn collect_records(root: &Path) -> Result<BTreeMap<String, FileRecord>, Error> {
    fn visit(
        base: &Path,
        current: &Path,
        records: &mut BTreeMap<String, FileRecord>,
    ) -> Result<(), Error> {
        for entry in fs::read_dir(current)? {
            let entry = entry?;
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)?;
            if metadata.file_type().is_symlink() {
                return Err(Error::Invalid(format!(
                    "symlink found in backup staging: {}",
                    path.display()
                )));
            }
            if metadata.is_dir() {
                visit(base, &path, records)?;
            } else if metadata.is_file() {
                let relative = normalized_relative(base, &path)?;
                records.insert(relative, record(&path)?);
            } else {
                return Err(Error::Invalid("unsupported staged file type".into()));
            }
        }
        Ok(())
    }
    let mut records = BTreeMap::new();
    visit(root, root, &mut records)?;
    Ok(records)
}

fn record(path: &Path) -> Result<FileRecord, Error> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut bytes = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        bytes = bytes
            .checked_add(read as u64)
            .ok_or_else(|| Error::Invalid("file size overflow".into()))?;
        hasher.update(&buffer[..read]);
    }
    Ok(FileRecord {
        bytes,
        sha256: hex::encode(hasher.finalize()),
    })
}

fn normalized_relative(base: &Path, path: &Path) -> Result<String, Error> {
    let relative = path
        .strip_prefix(base)
        .map_err(|_| Error::Invalid("path escaped backup root".into()))?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(value) => parts.push(value.to_string_lossy().into_owned()),
            _ => return Err(Error::Invalid("non-normal backup path".into())),
        }
    }
    Ok(parts.join("/"))
}

fn write_archive(root: &Path, manifest: &Manifest, output: &File) -> Result<(), Error> {
    let encoder = GzEncoder::new(output, Compression::default());
    let mut archive = Builder::new(encoder);
    let manifest_bytes = serde_json::to_vec_pretty(manifest)?;
    let mut header = Header::new_gnu();
    header.set_size(manifest_bytes.len() as u64);
    header.set_mode(0o600);
    header.set_mtime(manifest.created_unix_seconds);
    header.set_cksum();
    archive.append_data(&mut header, MANIFEST, manifest_bytes.as_slice())?;
    for relative in manifest.files.keys() {
        let path = root.join(relative);
        let mut header = Header::new_gnu();
        header.set_metadata(&fs::metadata(&path)?);
        header.set_mode(0o600);
        header.set_mtime(manifest.created_unix_seconds);
        header.set_cksum();
        archive.append_data(&mut header, relative, File::open(path)?)?;
    }
    archive.into_inner()?.finish()?.sync_all()?;
    Ok(())
}

fn extract_verified(archive_path: &Path, root: &Path) -> Result<Manifest, Error> {
    let decoder = GzDecoder::new(File::open(archive_path)?);
    let mut archive = Archive::new(decoder);
    let mut manifest = None;
    let mut extracted = BTreeSet::new();
    for (index, entry) in archive.entries()?.enumerate() {
        let mut entry = entry?;
        if entry.header().entry_type() != EntryType::Regular {
            return Err(Error::Invalid(
                "archive contains a non-regular entry".into(),
            ));
        }
        let raw_path = entry.path()?.into_owned();
        let relative = safe_archive_path(&raw_path)?;
        if !extracted.insert(relative.clone()) {
            return Err(Error::Invalid(format!(
                "duplicate archive path: {relative}"
            )));
        }
        if relative == MANIFEST {
            if index != 0 {
                return Err(Error::Invalid(
                    "manifest must be the first archive entry".into(),
                ));
            }
            if entry.size() > 4 * 1024 * 1024 {
                return Err(Error::Invalid("manifest is too large".into()));
            }
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes)?;
            manifest = Some(serde_json::from_slice::<Manifest>(&bytes)?);
            validate_manifest(manifest.as_ref().expect("manifest just assigned"))?;
            continue;
        }
        let manifest = manifest
            .as_ref()
            .ok_or_else(|| Error::Invalid("manifest must be the first archive entry".into()))?;
        if !relative.starts_with("data/") {
            return Err(Error::Invalid(format!(
                "unexpected archive path: {relative}"
            )));
        }
        let expected = manifest
            .files
            .get(&relative)
            .ok_or_else(|| Error::Invalid(format!("undeclared archive path: {relative}")))?;
        if entry.size() != expected.bytes {
            return Err(Error::Invalid(format!(
                "archive size does not match manifest for {relative}"
            )));
        }
        let destination = root.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut output = File::create_new(destination)?;
        io::copy(&mut entry, &mut output)?;
        output.sync_all()?;
    }
    let manifest = manifest.ok_or_else(|| Error::Invalid("manifest is missing".into()))?;
    let actual = collect_records(root)?;
    let expected = manifest
        .files
        .iter()
        .map(|(path, record)| Ok((path.clone(), record.clone())))
        .collect::<Result<BTreeMap<_, _>, Error>>()?;
    if actual != expected {
        return Err(Error::Invalid(
            "archive contents do not match the integrity manifest".into(),
        ));
    }
    Ok(manifest)
}

fn validate_manifest(manifest: &Manifest) -> Result<(), Error> {
    if manifest.format != FORMAT {
        return Err(Error::Invalid(format!(
            "unsupported backup format: {}",
            manifest.format
        )));
    }
    if manifest.files.is_empty() {
        return Err(Error::Invalid("manifest contains no files".into()));
    }
    for (path, record) in &manifest.files {
        if safe_archive_path(Path::new(path))? != *path || !path.starts_with("data/") {
            return Err(Error::Invalid(format!("unsafe manifest path: {path}")));
        }
        if record.sha256.len() != 64 || !record.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(Error::Invalid(format!("invalid digest for {path}")));
        }
    }
    Ok(())
}

fn safe_archive_path(path: &Path) -> Result<String, Error> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => {
                let value = value
                    .to_str()
                    .ok_or_else(|| Error::Invalid("archive path is not UTF-8".into()))?;
                if value.is_empty() {
                    return Err(Error::Invalid("archive path has an empty component".into()));
                }
                parts.push(value.to_owned());
            }
            _ => return Err(Error::Invalid("archive contains an unsafe path".into())),
        }
    }
    if parts.is_empty() {
        return Err(Error::Invalid("archive contains an empty path".into()));
    }
    Ok(parts.join("/"))
}

fn verify_application_consistency(data: &Path) -> Result<(), Error> {
    for name in SQLITE_FILES {
        let path = data.join(name);
        if path.exists() {
            let connection = Connection::open_with_flags(
                &path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            quick_check(&connection)?;
        }
    }
    verify_dsvire_blobs(data)?;
    verify_companion_blobs(data)?;
    Ok(())
}

fn verify_dsvire_blobs(data: &Path) -> Result<(), Error> {
    let database = data.join("dsvire-jobs.sqlite3");
    if !database.exists() {
        return Ok(());
    }
    let connection =
        Connection::open_with_flags(database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut statement = connection.prepare(
        "SELECT blob_path, source_bytes, source_sha256 FROM dsvire_jobs WHERE blob_released_at IS NULL",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (relative, bytes, sha256) = row?;
        let relative = safe_managed_relative(&relative)?;
        let path = data.join("dsvire-uploads").join(relative);
        let actual = record(&path).map_err(|error| {
            Error::Invalid(format!("referenced DS-ViRe source is unreadable: {error}"))
        })?;
        if actual.bytes != u64::try_from(bytes).unwrap_or(u64::MAX) || actual.sha256 != sha256 {
            return Err(Error::Invalid(
                "referenced DS-ViRe source does not match its database record".into(),
            ));
        }
    }
    Ok(())
}

fn verify_companion_blobs(data: &Path) -> Result<(), Error> {
    let database = data.join("companion.sqlite");
    if !database.exists() {
        return Ok(());
    }
    let connection =
        Connection::open_with_flags(database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut statement =
        connection.prepare("SELECT owner_email, project_id, name, bytes, sha256 FROM artifacts")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;
    for row in rows {
        let (owner, project, name, bytes, sha256) = row?;
        let owner_hash = hex::encode(Sha256::digest(owner.as_bytes()));
        let path = data
            .join("companion_artifacts")
            .join(safe_component(&owner_hash)?)
            .join(safe_component(&project)?)
            .join(safe_component(&name)?);
        let actual = record(&path).map_err(|error| {
            Error::Invalid(format!(
                "referenced Companion artifact is unreadable: {error}"
            ))
        })?;
        if actual.bytes != u64::try_from(bytes).unwrap_or(u64::MAX) || actual.sha256 != sha256 {
            return Err(Error::Invalid(
                "referenced Companion artifact does not match its database record".into(),
            ));
        }
    }
    Ok(())
}

fn safe_managed_relative(value: &str) -> Result<PathBuf, Error> {
    let path = Path::new(value);
    if path.is_absolute()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(Error::Invalid(
            "unsafe managed blob path in database".into(),
        ));
    }
    Ok(path.to_path_buf())
}

fn safe_component(value: &str) -> Result<&str, Error> {
    let path = Path::new(value);
    if value.is_empty()
        || path.components().count() != 1
        || !matches!(path.components().next(), Some(Component::Normal(_)))
    {
        return Err(Error::Invalid(
            "unsafe artifact path component in database".into(),
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    fn fixture(root: &Path) {
        fs::create_dir_all(root.join("dsvire-uploads/objects")).unwrap();
        fs::create_dir_all(root.join("dsvire-uploads/tmp")).unwrap();
        fs::write(root.join("dsvire-uploads/tmp/in-flight.part"), b"partial").unwrap();
        fs::create_dir_all(root.join("companion_artifacts")).unwrap();
        let bytes = b"%PDF-1.7\nfixture";
        fs::write(root.join("dsvire-uploads/objects/job.pdf"), bytes).unwrap();
        let sha = hex::encode(Sha256::digest(bytes));
        let db = Connection::open(root.join("dsvire-jobs.sqlite3")).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=WAL; CREATE TABLE dsvire_jobs (blob_path TEXT, source_bytes INTEGER, source_sha256 TEXT, blob_released_at INTEGER);",
        )
        .unwrap();
        db.execute(
            "INSERT INTO dsvire_jobs VALUES (?1, ?2, ?3, NULL)",
            params!["objects/job.pdf", bytes.len() as i64, sha],
        )
        .unwrap();
    }

    #[test]
    fn round_trip_uses_online_wal_snapshot_and_restores_verified_state() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("live");
        fs::create_dir(&data).unwrap();
        fixture(&data);
        let writer = Connection::open(data.join("dsvire-jobs.sqlite3")).unwrap();
        writer
            .execute_batch("BEGIN IMMEDIATE; UPDATE dsvire_jobs SET source_bytes = source_bytes;")
            .unwrap();

        let archive = temp.path().join("backup.tar.gz");
        let manifest = create(&data, &archive).unwrap();
        assert!(manifest.files.contains_key("data/dsvire-jobs.sqlite3"));
        assert!(!manifest.files.keys().any(|path| path.ends_with("-wal")));
        assert!(!manifest.files.keys().any(|path| path.contains("/tmp/")));
        verify(&archive).unwrap();
        let restored = temp.path().join("restored");
        restore(&archive, &restored).unwrap();
        assert_eq!(
            fs::read(restored.join("dsvire-uploads/objects/job.pdf")).unwrap(),
            b"%PDF-1.7\nfixture"
        );
        writer.execute_batch("ROLLBACK").unwrap();
    }

    #[test]
    fn corruption_is_rejected_without_creating_destination() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("live");
        fs::create_dir(&data).unwrap();
        fixture(&data);
        let archive = temp.path().join("backup.tar.gz");
        create(&data, &archive).unwrap();
        let mut bytes = fs::read(&archive).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0x55;
        fs::write(&archive, bytes).unwrap();
        let destination = temp.path().join("restored");
        assert!(restore(&archive, &destination).is_err());
        assert!(!destination.exists());
    }

    #[test]
    fn traversal_and_non_regular_entries_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let archive_path = temp.path().join("unsafe.tar.gz");
        let output = File::create(&archive_path).unwrap();
        let encoder = GzEncoder::new(output, Compression::default());
        let mut archive = Builder::new(encoder);
        let mut header = Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o600);
        header.set_cksum();
        // Build the raw name because tar's safe API correctly refuses it.
        header.as_mut_bytes()[..13].copy_from_slice(b"../escape.txt");
        header.set_cksum();
        archive.append(&header, &b"x"[..]).unwrap();
        archive.into_inner().unwrap().finish().unwrap();
        assert!(verify(&archive_path).is_err());
        assert!(!temp.path().join("escape.txt").exists());
    }

    #[test]
    fn missing_or_modified_referenced_blob_fails_closed() {
        let temp = tempfile::tempdir().unwrap();
        fixture(temp.path());
        fs::write(temp.path().join("dsvire-uploads/objects/job.pdf"), b"wrong").unwrap();
        let error = create(temp.path(), &temp.path().join("backup.tar.gz")).unwrap_err();
        assert!(error.to_string().contains("does not match"));
    }

    #[test]
    fn restore_never_replaces_existing_destination() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("live");
        fs::create_dir(&data).unwrap();
        fixture(&data);
        let archive = temp.path().join("backup.tar.gz");
        create(&data, &archive).unwrap();
        let destination = temp.path().join("existing");
        fs::create_dir(&destination).unwrap();
        fs::write(destination.join("sentinel"), b"keep").unwrap();
        assert!(restore(&archive, &destination).is_err());
        assert_eq!(fs::read(destination.join("sentinel")).unwrap(), b"keep");
    }
}
