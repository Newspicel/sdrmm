use std::{
    fs::{self, File},
    io::{BufWriter, ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

use crate::{
    BYTES_PER_SAMPLE, DATA_SUFFIX, DATATYPE_CF32_LE, META_SUFFIX, SIGMF_VERSION, SigmfError,
    SigmfMeta, data_path, lane_of, meta_path, publish_meta, refuse_channels, scan_collections,
    tmp_meta_path,
};

mod archive;
mod datatype;

pub use archive::{
    ARCHIVE_SUFFIX, Archive, ArchivedCollection, Member, claim_spool, read_archive, sweep_spools,
};
pub use datatype::Datatype;

pub const MAX_IMPORT_NAME_LEN: usize = 96;

const CHUNK_SAMPLES: usize = 64 * 1024;
/// Names the uploaded dataset file, which the stored copy is not.
const DATASET_KEY: &str = "core:dataset";
/// Hashes the uploaded bytes, which a conversion changes.
const HASH_KEY: &str = "core:sha512";

#[derive(Debug)]
pub struct Imported {
    pub stem: PathBuf,
    pub samples: u64,
}

pub fn import_pair(
    dir: &Path,
    name: &str,
    meta_json: &[u8],
    data: impl Read,
) -> Result<Imported, SigmfError> {
    import_read(dir, Upload::parse(name, meta_json)?, data)
}

pub fn import_archive(dir: &Path, archive: impl Read) -> Result<Imported, SigmfError> {
    fs::create_dir_all(dir)?;
    match read_archive(archive, dir)? {
        Archive::Pair(member) => import_member(dir, member),
        Archive::Collection(collection) => crate::collection::import_collection(dir, collection),
    }
}

fn import_read(dir: &Path, upload: Upload, data: impl Read) -> Result<Imported, SigmfError> {
    fs::create_dir_all(dir)?;
    let (stem, out) = claim_stem(dir, &upload.name)?;
    let samples = convert(out, upload.datatype, data);
    upload.publish(stem, samples)
}

/// A spooled cf32 member already holds the bytes the library stores, so it lands by rename
/// instead of being copied a second time.
fn import_member(dir: &Path, mut member: Member) -> Result<Imported, SigmfError> {
    let upload = Upload::parse(&member.name, &member.meta)?;
    if !upload.stored_as_is() {
        return import_read(dir, upload, member.data.open()?);
    }
    let (stem, placeholder) = claim_stem(dir, &upload.name)?;
    drop(placeholder);
    let samples = member
        .data
        .land(&data_path(&stem))
        .map_err(SigmfError::from)
        .and_then(|()| stored_samples(&stem));
    upload.publish(stem, samples)
}

struct Upload {
    name: String,
    meta: SigmfMeta,
    datatype: Datatype,
}

impl Upload {
    fn parse(name: &str, meta_json: &[u8]) -> Result<Self, SigmfError> {
        let name = sanitize(name)?;
        let meta: SigmfMeta = serde_json::from_slice(meta_json)?;
        let datatype = Datatype::parse(&meta.global.datatype)
            .ok_or_else(|| SigmfError::UnsupportedDatatype(meta.global.datatype.clone()))?;
        refuse_padding(&meta)?;
        refuse_channels(&meta)?;
        Ok(Self {
            name,
            meta,
            datatype,
        })
    }

    fn stored_as_is(&self) -> bool {
        Datatype::parse(DATATYPE_CF32_LE) == Some(self.datatype)
    }

    fn publish(
        self,
        stem: PathBuf,
        samples: Result<u64, SigmfError>,
    ) -> Result<Imported, SigmfError> {
        let samples = match samples {
            Ok(samples) => samples,
            Err(err) => {
                let _ = fs::remove_file(data_path(&stem));
                return Err(err);
            }
        };
        let converted = !self.stored_as_is();
        let Self { name, mut meta, .. } = self;
        DATATYPE_CF32_LE.clone_into(&mut meta.global.datatype);
        if meta.global.version.is_empty() {
            SIGMF_VERSION.clone_into(&mut meta.global.version);
        }
        if meta.global.name.is_none() {
            meta.global.name = Some(name);
        }
        meta.global.extra.remove(DATASET_KEY);
        if converted {
            meta.global.extra.remove(HASH_KEY);
        }
        if let Err(err) = publish_meta(&stem, &meta) {
            let _ = fs::remove_file(data_path(&stem));
            let _ = fs::remove_file(tmp_meta_path(&stem));
            return Err(err);
        }
        Ok(Imported { stem, samples })
    }
}

/// Bytes `SigMF` marks as not samples would be read as IQ and shift every sample after them.
fn refuse_padding(meta: &SigmfMeta) -> Result<(), SigmfError> {
    let padded =
        |value: Option<&serde_json::Value>| value.is_some_and(|bytes| bytes.as_u64() != Some(0));
    let headers = meta
        .captures
        .iter()
        .any(|capture| padded(capture.extra.get("core:header_bytes")));
    if headers || padded(meta.global.extra.get("core:trailing_bytes")) {
        return Err(SigmfError::Malformed(
            "header or trailing bytes in the data are not supported".to_owned(),
        ));
    }
    Ok(())
}

pub fn sanitize(name: &str) -> Result<String, SigmfError> {
    let trimmed = name.trim();
    let base = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches(ARCHIVE_SUFFIX)
        .trim_end_matches(META_SUFFIX)
        .trim_end_matches(DATA_SUFFIX);
    let kept: String = base
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
                character
            } else {
                '_'
            }
        })
        .take(MAX_IMPORT_NAME_LEN)
        .collect();
    let kept = kept.trim_matches('.').to_owned();
    if kept.is_empty() {
        return Err(SigmfError::Malformed(
            "the upload carries no usable file name".to_owned(),
        ));
    }
    Ok(kept)
}

/// A free stem, claimed by creating its data file so two uploads of one name never share it.
fn claim_stem(dir: &Path, name: &str) -> Result<(PathBuf, File), SigmfError> {
    let collections = scan_collections(dir)?;
    let mut candidate = dir.join(name);
    let mut n = 2;
    loop {
        let taken = meta_path(&candidate).exists()
            || crate::collection::holds(&candidate)
            || collections
                .iter()
                .any(|collection| lane_of(collection, &candidate).is_some());
        if !taken {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(data_path(&candidate))
            {
                Ok(file) => return Ok((candidate, file)),
                Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
                Err(err) => return Err(err.into()),
            }
        }
        candidate = dir.join(format!("{name}-{n}"));
        n += 1;
    }
}

fn stored_samples(stem: &Path) -> Result<u64, SigmfError> {
    let bytes = fs::metadata(data_path(stem))?.len();
    counted(bytes / BYTES_PER_SAMPLE, bytes % BYTES_PER_SAMPLE)
}

fn counted(samples: u64, held: u64) -> Result<u64, SigmfError> {
    if held != 0 {
        return Err(SigmfError::Malformed(format!(
            "the upload ends {held} bytes into a sample"
        )));
    }
    if samples == 0 {
        return Err(SigmfError::Malformed(
            "the upload carries no samples".to_owned(),
        ));
    }
    Ok(samples)
}

fn convert(out: File, datatype: Datatype, mut data: impl Read) -> Result<u64, SigmfError> {
    let mut out = BufWriter::new(out);
    let stride = datatype.bytes_per_sample();
    let mut input = vec![0u8; CHUNK_SAMPLES * stride];
    let mut encoded = Vec::with_capacity(CHUNK_SAMPLES * 8);
    let mut held = 0usize;
    let mut samples = 0u64;
    loop {
        let read = data.read(&mut input[held..])?;
        if read == 0 {
            break;
        }
        held += read;
        let whole = held - held % stride;
        encoded.clear();
        for chunk in input[..whole].chunks_exact(stride) {
            let (re, im) = datatype.sample(chunk);
            encoded.extend_from_slice(&re.to_le_bytes());
            encoded.extend_from_slice(&im.to_le_bytes());
        }
        out.write_all(&encoded)?;
        samples += (whole / stride) as u64;
        input.copy_within(whole..held, 0);
        held -= whole;
    }
    out.flush()?;
    out.get_ref().sync_all()?;
    counted(samples, held as u64)
}

#[cfg(test)]
mod tests {
    use num_complex::Complex;
    use tempfile::TempDir;

    use super::*;
    use crate::{Export, ExportKind, SigmfReader, SigmfWriter};

    fn meta_json(datatype: &str) -> Vec<u8> {
        serde_json::json!({
            "global": {
                "core:datatype": datatype,
                "core:version": "1.2.6",
                "core:sample_rate": 250_000.0,
            },
            "captures": [{ "core:sample_start": 0, "core:frequency": 100e6 }],
        })
        .to_string()
        .into_bytes()
    }

    fn ci16(samples: &[(i16, i16)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (re, im) in samples {
            bytes.extend_from_slice(&re.to_le_bytes());
            bytes.extend_from_slice(&im.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn a_ci16_upload_is_stored_as_the_cf32_the_player_reads() {
        let dir = TempDir::new().expect("temp");
        let data = ci16(&[(16_384, -16_384), (0, 32_767)]);
        let imported = import_pair(
            dir.path(),
            "airband.sigmf-meta",
            &meta_json("ci16_le"),
            data.as_slice(),
        )
        .expect("imports");
        assert_eq!(imported.samples, 2);
        assert_eq!(
            imported.stem.file_name().and_then(|n| n.to_str()),
            Some("airband")
        );

        let mut reader = SigmfReader::open(&imported.stem).expect("plays back");
        assert_eq!(reader.meta().global.sample_rate, Some(250_000.0));
        assert_eq!(reader.meta().captures[0].frequency, Some(100e6));
        let mut block = [Complex::new(0.0f32, 0.0); 2];
        assert_eq!(reader.read_block(&mut block).expect("read"), 2);
        assert!((block[0].re - 0.5).abs() < 1e-3, "{:?}", block[0]);
        assert!((block[0].im + 0.5).abs() < 1e-3, "{:?}", block[0]);
    }

    #[test]
    fn an_upload_with_interleaved_channels_is_refused() {
        let dir = TempDir::new().expect("temp");
        let mut meta: serde_json::Value =
            serde_json::from_slice(&meta_json("ci16_le")).expect("json");
        meta["global"]["core:num_channels"] = 2.into();
        let data = ci16(&[(1, 1), (2, 2)]);
        let err = import_pair(
            dir.path(),
            "stereo",
            meta.to_string().as_bytes(),
            data.as_slice(),
        )
        .expect_err("two channels");
        assert!(err.to_string().contains("channels"), "{err}");
        assert!(scan_stems_empty(dir.path()));
    }

    #[test]
    fn a_cf32_upload_crosses_over_bit_exact() {
        let dir = TempDir::new().expect("temp");
        let sent = [Complex::new(0.125f32, -0.25), Complex::new(-1.0, 0.75)];
        let mut data = Vec::new();
        for sample in sent {
            data.extend_from_slice(&sample.re.to_le_bytes());
            data.extend_from_slice(&sample.im.to_le_bytes());
        }
        let imported = import_pair(dir.path(), "exact", &meta_json("cf32_le"), data.as_slice())
            .expect("imports");
        let mut reader = SigmfReader::open(&imported.stem).expect("plays back");
        let mut block = [Complex::new(0.0f32, 0.0); 2];
        reader.read_block(&mut block).expect("read");
        assert_eq!(block, sent);
    }

    #[test]
    fn an_upload_never_lands_on_a_recording_that_is_already_there() {
        let dir = TempDir::new().expect("temp");
        let data = ci16(&[(1, 1)]);
        let first =
            import_pair(dir.path(), "same", &meta_json("ci16_le"), data.as_slice()).expect("first");
        let second = import_pair(dir.path(), "same", &meta_json("ci16_le"), data.as_slice())
            .expect("second");
        assert_ne!(first.stem, second.stem);
        assert_eq!(
            second.stem.file_name().and_then(|n| n.to_str()),
            Some("same-2")
        );
    }

    #[test]
    fn two_uploads_of_one_name_never_claim_the_same_stem() {
        let dir = TempDir::new().expect("temp");
        let (first, _first) = claim_stem(dir.path(), "take").expect("first");
        let (second, _second) = claim_stem(dir.path(), "take").expect("second");
        assert_eq!(first, dir.path().join("take"));
        assert_eq!(second, dir.path().join("take-2"));
    }

    #[test]
    fn header_bytes_in_a_capture_are_refused_rather_than_read_as_samples() {
        let dir = TempDir::new().expect("temp");
        let meta = serde_json::json!({
            "global": { "core:datatype": "ci16_le", "core:version": "1.2.6" },
            "captures": [{ "core:sample_start": 0, "core:header_bytes": 4 }],
        })
        .to_string();
        let err = import_pair(dir.path(), "ncd", meta.as_bytes(), [0u8; 8].as_slice())
            .expect_err("a header is not IQ");
        assert!(matches!(err, SigmfError::Malformed(_)), "{err}");
        assert!(scan_stems_empty(dir.path()));
    }

    #[test]
    fn an_import_keeps_keys_it_does_not_model_and_drops_a_stale_hash() {
        let dir = TempDir::new().expect("temp");
        let meta = serde_json::json!({
            "global": {
                "core:datatype": "ci16_le",
                "core:version": "1.2.6",
                "core:author": "someone",
                "core:sha512": "00",
            },
            "captures": [{ "core:sample_start": 0, "core:header_bytes": 0, "other:gain": 3 }],
        })
        .to_string();
        let data = ci16(&[(1, 1)]);
        let imported =
            import_pair(dir.path(), "kept", meta.as_bytes(), data.as_slice()).expect("imports");
        let stored = crate::read_meta(&imported.stem).expect("meta");
        assert_eq!(stored.global.extra["core:author"], "someone");
        assert!(!stored.global.extra.contains_key("core:sha512"));
        assert_eq!(stored.captures[0].extra["other:gain"], 3);
    }

    #[test]
    fn a_datatype_no_player_can_read_leaves_nothing_behind() {
        let dir = TempDir::new().expect("temp");
        let err = import_pair(
            dir.path(),
            "real",
            &meta_json("rf32_le"),
            [0u8; 8].as_slice(),
        )
        .expect_err("real samples are not IQ");
        assert!(matches!(err, SigmfError::UnsupportedDatatype(_)));
        assert!(scan_stems_empty(dir.path()));
    }

    #[test]
    fn an_upload_that_ends_mid_sample_is_refused_rather_than_stored_short() {
        let dir = TempDir::new().expect("temp");
        let mut data = ci16(&[(1, 1), (2, 2)]);
        data.truncate(data.len() - 1);
        let err = import_pair(dir.path(), "cut", &meta_json("ci16_le"), data.as_slice())
            .expect_err("a sample is cut in half");
        assert!(matches!(err, SigmfError::Malformed(_)), "{err}");
        assert!(scan_stems_empty(dir.path()));
    }

    #[test]
    fn an_imported_meta_is_published_through_its_tmp_name() {
        let dir = TempDir::new().expect("temp");
        std::fs::create_dir(tmp_meta_path(&dir.path().join("blocked"))).expect("block the rename");
        let data = ci16(&[(1, 1)]);
        let err = import_pair(
            dir.path(),
            "blocked",
            &meta_json("ci16_le"),
            data.as_slice(),
        )
        .expect_err("the tmp name is taken by a directory");
        assert!(matches!(err, SigmfError::Io(_)), "{err}");
        assert!(!meta_path(&dir.path().join("blocked")).exists());
        assert!(crate::scan_stems(dir.path()).expect("scan").is_empty());
    }

    #[test]
    fn an_upload_with_no_samples_leaves_nothing_behind() {
        let dir = TempDir::new().expect("temp");
        let err = import_pair(dir.path(), "empty", &meta_json("ci16_le"), [].as_slice())
            .expect_err("no samples");
        assert!(matches!(err, SigmfError::Malformed(_)));
        assert!(scan_stems_empty(dir.path()));
    }

    fn scan_stems_empty(dir: &Path) -> bool {
        crate::scan_stems(dir).expect("scan").is_empty()
            && std::fs::read_dir(dir)
                .expect("read dir")
                .filter_map(Result::ok)
                .all(|entry| entry.path().extension().is_none())
    }

    #[test]
    fn an_archive_lands_in_the_library_under_its_own_name() {
        let source = TempDir::new().expect("temp");
        let stem = source.path().join("from-archive");
        let mut writer =
            SigmfWriter::create(&stem, 48_000.0, 100e6, "upload fixture").expect("create");
        writer
            .write_block(&[Complex::new(0.5f32, -0.5); 64])
            .expect("write");
        writer.finalize().expect("finalize");
        let mut export = Export::open(&stem, ExportKind::SigmfArchive).expect("export");
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut export, &mut bytes).expect("read");

        let library = TempDir::new().expect("temp");
        let imported = import_archive(library.path(), bytes.as_slice()).expect("imports");
        assert_eq!(
            imported.stem.file_name().and_then(|n| n.to_str()),
            Some("from-archive")
        );
        assert_eq!(imported.samples, 64);
        let mut left: Vec<String> = std::fs::read_dir(library.path())
            .expect("library")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        left.sort();
        assert_eq!(
            left,
            ["from-archive.sigmf-data", "from-archive.sigmf-meta"],
            "the spooled data member is gone once converted"
        );
    }

    #[test]
    fn an_upload_never_lands_on_a_lane_name_of_a_collection() {
        let dir = TempDir::new().expect("temp");
        crate::library::tests::collection(dir.path(), "take", 2, 4);
        let data = ci16(&[(1, 1)]);
        let imported = import_pair(
            dir.path(),
            "take-lane5",
            &meta_json("ci16_le"),
            data.as_slice(),
        )
        .expect("imports");
        assert_eq!(imported.stem, dir.path().join("take-lane5-2"));
        assert!(
            crate::scan_library(dir.path())
                .expect("scan")
                .contains(&crate::Stored::Recording(imported.stem))
        );
    }

    #[test]
    fn a_name_that_reaches_out_of_the_library_is_flattened() {
        assert_eq!(sanitize("../../etc/passwd").expect("kept"), "passwd");
        assert_eq!(sanitize("sub/dir/take.sigmf").expect("kept"), "take");
        assert_eq!(sanitize("odd name!.sigmf-data").expect("kept"), "odd_name_");
        assert_eq!(
            sanitize(&"x".repeat(500)).expect("kept").len(),
            MAX_IMPORT_NAME_LEN
        );
        assert!(sanitize("  ").is_err());
        assert!(sanitize("..").is_err());
    }
}
