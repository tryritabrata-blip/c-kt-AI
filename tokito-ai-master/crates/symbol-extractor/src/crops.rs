//! Resolving `crop_uri` values to verified image bytes.
//!
//! CONTRACTS.md §1 calls `crop_uri` "opaque to the extractor", meaning the
//! extractor must not parse meaning out of it — but *something* has to fetch the
//! pixels, because the pins only exist in the image. That fetch lives behind
//! [`CropStore`] so the hackathon slice can read the checked-out DS-ViRe fixture
//! crops while a future DS-ViRe pack service drops in unchanged.
//!
//! **Why every load is hash-verified:** the region's `content_hash` is the
//! provenance anchor for every pin extracted from it (pipeline doc gate 10). A
//! crop whose bytes don't match that digest is not the evidence the bundle
//! claims, so reading pins from it would attach a real datasheet citation to an
//! unrelated picture. That failure is silent and unauditable, so the load fails
//! instead.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tokito_catalog::pipeline::evidence::Region;

/// Image bytes for one evidence region, digest-checked against the bundle.
#[derive(Debug, Clone)]
pub struct LoadedCrop {
    pub region_id: String,
    /// IANA media type for the Anthropic `image` content block.
    pub media_type: &'static str,
    pub bytes: Vec<u8>,
}

/// Why a crop could not be turned into trustworthy image bytes.
#[derive(Debug, thiserror::Error)]
pub enum CropError {
    #[error("crop_uri {uri:?} is not a dsvire:// URI")]
    UnsupportedScheme { uri: String },

    #[error("crop_uri {uri:?} has no file path after the pack namespace")]
    MalformedUri { uri: String },

    #[error("crop_uri {uri:?} contains a path segment that escapes the crop root")]
    UnsafePath { uri: String },

    #[error(
        "crop for region {region_id} is not available at {path} — run \
         `python3 scripts/build_fixture.py <slug>` in tokito-dsvire to materialize \
         the crops, or point --crop-root at a directory that already has them"
    )]
    Missing { region_id: String, path: PathBuf },

    #[error("crop for region {region_id} could not be read from {path}: {source}")]
    Io {
        region_id: String,
        path: PathBuf,
        source: std::io::Error,
    },

    #[error(
        "crop for region {region_id} hashes to sha256:{found} but the bundle \
         declares {declared} — the evidence and the image on disk disagree"
    )]
    DigestMismatch {
        region_id: String,
        declared: String,
        found: String,
    },

    #[error("crop for region {region_id} has unsupported image extension {ext:?}")]
    UnsupportedImageType { region_id: String, ext: String },
}

/// Source of evidence-crop bytes.
pub trait CropStore {
    fn load(&self, region: &Region) -> Result<LoadedCrop, CropError>;
}

/// Reads crops from a local directory tree. Fixture URIs map to the layout
/// produced by DS-ViRe's `scripts/build_fixture.py`
/// (`fixtures/crops/<slug>/<region_id>.webp`). Production pack URIs map to
/// DS-ViRe's content-addressed layout
/// (`packs/<pack-id>/crops/<region_id>.webp`).
///
/// The crops are deliberately **not** committed to `tokito-dsvire` (they are
/// derivative works of vendor datasheets), so the root is operator-supplied.
#[derive(Debug, Clone)]
pub struct FileCropStore {
    root: PathBuf,
}

impl FileCropStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Map a DS-ViRe URI onto the local crop root.
    ///
    /// `fixture` keeps the fixture's `<slug>/<region>` layout. The production
    /// `pack` namespace records `<pack-id>/<region>` but stores crops under a
    /// `crops` directory, so it maps to `<root>/<pack-id>/crops/<region>`.
    fn path_for(&self, uri: &str) -> Result<PathBuf, CropError> {
        let rest = uri
            .strip_prefix("dsvire://")
            .ok_or_else(|| CropError::UnsupportedScheme {
                uri: uri.to_string(),
            })?;

        let mut segments = rest.split('/').filter(|s| !s.is_empty());
        let namespace = segments.next().ok_or_else(|| CropError::MalformedUri {
            uri: uri.to_string(),
        })?;

        let mut path = self.root.clone();
        if namespace == "pack" {
            let pack_id = segments.next().ok_or_else(|| CropError::MalformedUri {
                uri: uri.to_string(),
            })?;
            push_safe_segment(&mut path, pack_id, uri)?;
            path.push("crops");
        }

        let mut any = false;
        for segment in segments {
            push_safe_segment(&mut path, segment, uri)?;
            any = true;
        }
        if !any {
            return Err(CropError::MalformedUri {
                uri: uri.to_string(),
            });
        }
        Ok(path)
    }
}

fn push_safe_segment(path: &mut PathBuf, segment: &str, uri: &str) -> Result<(), CropError> {
    if segment == "." || segment == ".." || segment.contains('\\') {
        return Err(CropError::UnsafePath {
            uri: uri.to_string(),
        });
    }
    path.push(segment);
    Ok(())
}

impl CropStore for FileCropStore {
    fn load(&self, region: &Region) -> Result<LoadedCrop, CropError> {
        let path = self.path_for(&region.crop_uri)?;
        let media_type = media_type_for(&region.region_id, &path)?;

        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
                return Err(CropError::Missing {
                    region_id: region.region_id.clone(),
                    path,
                })
            }
            Err(source) => {
                return Err(CropError::Io {
                    region_id: region.region_id.clone(),
                    path,
                    source,
                })
            }
        };

        verify_digest(&region.region_id, &region.content_hash, &bytes)?;

        Ok(LoadedCrop {
            region_id: region.region_id.clone(),
            media_type,
            bytes,
        })
    }
}

/// Confirm the bytes on disk are the bytes the bundle cited.
fn verify_digest(region_id: &str, declared: &str, bytes: &[u8]) -> Result<(), CropError> {
    let found = hex::encode(Sha256::digest(bytes));
    let expected = declared.strip_prefix("sha256:").unwrap_or(declared);
    if found == expected {
        Ok(())
    } else {
        Err(CropError::DigestMismatch {
            region_id: region_id.to_string(),
            declared: declared.to_string(),
            found,
        })
    }
}

fn media_type_for(region_id: &str, path: &Path) -> Result<&'static str, CropError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "webp" => Ok("image/webp"),
        "png" => Ok("image/png"),
        "jpg" | "jpeg" => Ok("image/jpeg"),
        "gif" => Ok("image/gif"),
        _ => Err(CropError::UnsupportedImageType {
            region_id: region_id.to_string(),
            ext,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokito_catalog::pipeline::evidence::{
        RegionType, RegionVerification, ScoreSemantics, VerificationMethod, VerificationOutcome,
    };

    fn region(crop_uri: &str, content_hash: &str) -> Region {
        Region {
            region_id: "r_pinout_01".into(),
            kind: RegionType::Pinout,
            page: 3,
            bbox_norm: [0.1, 0.1, 0.9, 0.5],
            crop_uri: crop_uri.into(),
            content_hash: content_hash.into(),
            verification: RegionVerification {
                method: VerificationMethod::EvidenceGatedVisual,
                policy_version: "fixture.egvv@1.0.0".into(),
                outcome: VerificationOutcome::Accepted,
                score: 0.97,
                score_semantics: ScoreSemantics::CalibratedProbability,
            },
            caption: None,
        }
    }

    #[test]
    fn maps_pack_uri_onto_the_crop_root() {
        let store = FileCropStore::new("/crops");
        let path = store
            .path_for("dsvire://fixture/tps5430ddar/r_pinout_01.webp")
            .unwrap();
        assert_eq!(
            path,
            PathBuf::from("/crops")
                .join("tps5430ddar")
                .join("r_pinout_01.webp")
        );
    }

    #[test]
    fn maps_production_pack_uri_onto_dsvire_pack_layout() {
        let store = FileCropStore::new("/dsvire/packs");
        let path = store
            .path_for("dsvire://pack/83074fc1265c8e5c6639511b/r_pinout_01.webp")
            .unwrap();
        assert_eq!(
            path,
            PathBuf::from("/dsvire/packs")
                .join("83074fc1265c8e5c6639511b")
                .join("crops")
                .join("r_pinout_01.webp")
        );
    }

    #[test]
    fn rejects_traversal_and_foreign_schemes() {
        let store = FileCropStore::new("/crops");
        assert!(matches!(
            store.path_for("dsvire://fixture/../../etc/passwd"),
            Err(CropError::UnsafePath { .. })
        ));
        assert!(matches!(
            store.path_for("https://example.com/x.webp"),
            Err(CropError::UnsupportedScheme { .. })
        ));
        assert!(matches!(
            store.path_for("dsvire://fixture"),
            Err(CropError::MalformedUri { .. })
        ));
    }

    #[test]
    fn load_verifies_the_declared_digest() {
        let dir = tempfile::tempdir().unwrap();
        let slug_dir = dir.path().join("tps5430ddar");
        std::fs::create_dir_all(&slug_dir).unwrap();
        let bytes = b"not-really-a-webp";
        std::fs::write(slug_dir.join("r_pinout_01.webp"), bytes).unwrap();

        let store = FileCropStore::new(dir.path());
        let digest = hex::encode(Sha256::digest(bytes));

        let ok = store.load(&region(
            "dsvire://fixture/tps5430ddar/r_pinout_01.webp",
            &format!("sha256:{digest}"),
        ));
        let loaded = ok.expect("matching digest loads");
        assert_eq!(loaded.media_type, "image/webp");
        assert_eq!(loaded.bytes, bytes);

        let tampered = store.load(&region(
            "dsvire://fixture/tps5430ddar/r_pinout_01.webp",
            &format!("sha256:{}", "0".repeat(64)),
        ));
        assert!(matches!(tampered, Err(CropError::DigestMismatch { .. })));
    }

    #[test]
    fn missing_crop_says_how_to_produce_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileCropStore::new(dir.path());
        let err = store
            .load(&region(
                "dsvire://fixture/tps5430ddar/r_pinout_01.webp",
                &format!("sha256:{}", "a".repeat(64)),
            ))
            .expect_err("no crop on disk");
        assert!(matches!(err, CropError::Missing { .. }));
        assert!(err.to_string().contains("build_fixture.py"));
    }
}
