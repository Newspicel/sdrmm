use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
};

use sdrmm_codec::file::{AudioFile, AudioFileError};
use sdrmm_recorder::{AudioWriter, create_unique, import_name};

#[derive(Debug, thiserror::Error)]
pub(crate) enum ImportError {
    #[error("{0}")]
    Sound(#[from] AudioFileError),
    #[error("the upload carries no usable file name")]
    Name,
    #[error("{0}")]
    Write(#[from] io::Error),
}

/// Takes the sound file `upload` into the library at `dir` as a WAV under `name`, at the rate and
/// with the channels it came with.
pub(crate) fn import(dir: &Path, name: &str, upload: File) -> Result<PathBuf, ImportError> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let stem = Path::new(base)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| import_name(stem).ok())
        .ok_or(ImportError::Name)?;
    let mut sound = AudioFile::open(upload)?;
    let mut block = Vec::new();
    let spec = sound.next(&mut block)?.ok_or(AudioFileError::Silent)?;
    std::fs::create_dir_all(dir)?;
    let mut writer = create_unique(dir, &stem, |path| {
        AudioWriter::create(path, spec.sample_rate, spec.channels)
    })?;
    let path = writer.path().to_path_buf();
    let written = write(&mut writer, &mut sound, &mut block).and_then(|()| Ok(writer.finalize()?));
    if let Err(error) = written {
        if let Err(left) = std::fs::remove_file(&path) {
            tracing::warn!(path = %path.display(), error = %left, "a broken import stays behind");
        }
        return Err(error);
    }
    if sound.damaged() > 0 {
        tracing::warn!(path = %path.display(), damaged = sound.damaged(), "an import left out damaged stretches");
    }
    Ok(path)
}

fn write(
    writer: &mut AudioWriter,
    sound: &mut AudioFile,
    block: &mut Vec<f32>,
) -> Result<(), ImportError> {
    loop {
        writer.write_frames(block)?;
        if sound.next(block)?.is_none() {
            return Ok(());
        }
    }
}
