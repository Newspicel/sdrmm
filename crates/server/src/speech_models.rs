//! Speech models: downloaded once into the data directory, mapped on first use and kept while a
//! Transcriber names them.

mod download;

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock},
    time::Duration,
};

use reqwest::Client;
use sdrmm_dsp::audio::speech::{Recogniser, Weights};
use sdrmm_wire::{ModelState, SpeechModel, SpeechModelStatus};

use crate::supervise;

use download::{Download, Retry};

/// How long the download may stall before it counts as broken; the whole file takes minutes.
const STALL: Duration = Duration::from_secs(60);
const CONNECT: Duration = Duration::from_secs(30);
const RETRY: Retry = Retry {
    attempts: 8,
    pause: Duration::from_secs(3),
};

/// Why a model could not be removed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Removal {
    /// The fetch is still writing it; deleting now would let a retry put it back.
    Downloading,
    Failed(String),
}

#[derive(Default)]
pub(crate) struct SpeechModels {
    dir: RwLock<Option<PathBuf>>,
    active: Mutex<HashMap<SpeechModel, ModelState>>,
    loaded: Mutex<HashMap<SpeechModel, Arc<Recogniser>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SpeechModels {
    pub(crate) fn set_dir(&self, dir: PathBuf) {
        *self.dir.write().unwrap_or_else(PoisonError::into_inner) = Some(dir);
        locked(&self.loaded).clear();
    }

    pub(crate) fn path(&self, model: SpeechModel) -> Option<PathBuf> {
        self.dir
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|dir| dir.join(model.file_name()))
    }

    fn partial(&self, model: SpeechModel) -> Option<PathBuf> {
        self.path(model).map(|path| path.with_extension("part"))
    }

    pub(crate) fn installed(&self, model: SpeechModel) -> bool {
        self.path(model).is_some_and(|path| path.is_file())
    }

    pub(crate) fn statuses(&self) -> Vec<SpeechModelStatus> {
        let active = locked(&self.active);
        SpeechModel::ALL
            .into_iter()
            .map(|model| SpeechModelStatus {
                model,
                bytes: model.artifact().bytes,
                state: match active.get(&model) {
                    Some(state) => state.clone(),
                    None if self.installed(model) => ModelState::Ready,
                    None => ModelState::Missing,
                },
            })
            .collect()
    }

    /// Starts fetching `model`; false while it is already on its way.
    pub(crate) fn start(self: &Arc<Self>, model: SpeechModel) -> bool {
        {
            let mut active = locked(&self.active);
            if matches!(active.get(&model), Some(ModelState::Downloading { .. })) {
                return false;
            }
            active.insert(model, ModelState::Downloading { received: 0 });
        }
        let models = Arc::clone(self);
        supervise::detach("speech model download", async move {
            let outcome = supervise::catch(models.fetch(model))
                .await
                .unwrap_or_else(|panicked| Err(format!("Download crashed: {panicked}")));
            let mut active = locked(&models.active);
            match outcome {
                Ok(()) => {
                    active.remove(&model);
                }
                Err(error) => {
                    tracing::warn!(model = model.name(), %error, "speech model download failed");
                    active.insert(model, ModelState::Failed { error });
                }
            }
        });
        true
    }

    pub(crate) fn remove(&self, model: SpeechModel) -> Result<(), Removal> {
        let mut active = locked(&self.active);
        if matches!(active.get(&model), Some(ModelState::Downloading { .. })) {
            return Err(Removal::Downloading);
        }
        if matches!(active.get(&model), Some(ModelState::Failed { .. })) {
            active.remove(&model);
        }
        locked(&self.loaded).remove(&model);
        for path in [self.path(model), self.partial(model)]
            .into_iter()
            .flatten()
        {
            if path.is_file() {
                std::fs::remove_file(path).map_err(|error| Removal::Failed(error.to_string()))?;
            }
        }
        Ok(())
    }

    /// The model ready to run, read from disk the first time. Blocks while it reads.
    pub(crate) fn load(&self, model: SpeechModel) -> Result<Arc<Recogniser>, String> {
        if let Some(loaded) = locked(&self.loaded).get(&model) {
            return Ok(Arc::clone(loaded));
        }
        let path = self
            .path(model)
            .filter(|path| path.is_file())
            .ok_or_else(|| format!("{} is not downloaded", model.label()))?;
        let weights = map(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let recogniser = Arc::new(Recogniser::load(weights).map_err(|error| error.to_string())?);
        locked(&self.loaded).insert(model, Arc::clone(&recogniser));
        Ok(recogniser)
    }

    /// Lets go of every loaded model not `named`. A clip being read keeps its own hold.
    pub(crate) fn keep_only(&self, named: &HashSet<SpeechModel>) {
        locked(&self.loaded).retain(|model, _| named.contains(model));
    }

    async fn fetch(&self, model: SpeechModel) -> Result<(), String> {
        let (Some(path), Some(partial)) = (self.path(model), self.partial(model)) else {
            return Err("no data directory for models".to_owned());
        };
        if let Some(dir) = path.parent() {
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(|error| error.to_string())?;
        }
        let client = Client::builder()
            .connect_timeout(CONNECT)
            .read_timeout(STALL)
            .build()
            .map_err(|error| format!("no HTTP client: {error}"))?;
        let url = model.url();
        let download = Download {
            client: &client,
            url: &url,
            partial: &partial,
            artifact: model.artifact(),
        };
        download
            .run(&RETRY, |received| {
                locked(&self.active).insert(model, ModelState::Downloading { received });
            })
            .await?;
        tokio::fs::rename(&partial, &path)
            .await
            .map_err(|error| error.to_string())
    }
}

/// Maps a model file, so its weights are pages the system can drop and read again when memory
/// runs short, not heap.
///
/// SAFETY: a model is checked and renamed into place whole, and nothing here writes it after.
fn map(path: &Path) -> std::io::Result<Weights> {
    let file = File::open(path)?;
    let mapping = unsafe { memmap2::Mmap::map(&file) }?;
    Ok(Weights::new(mapping))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TINY: &[u8] = include_bytes!("../../dsp/src/audio/speech/fixtures/tiny.sdrmmnn");

    #[test]
    fn a_model_no_transcriber_names_is_let_go() {
        let models = SpeechModels::default();
        let dir = tempfile::tempdir().unwrap();
        models.set_dir(dir.path().to_path_buf());
        let model = SpeechModel::ParakeetTdtV3;
        std::fs::write(models.path(model).unwrap(), TINY).unwrap();
        let loaded = models.load(model).map_err(drop).unwrap();
        models.keep_only(&HashSet::from([model]));
        assert_eq!(Arc::strong_count(&loaded), 2);
        models.keep_only(&HashSet::new());
        assert_eq!(Arc::strong_count(&loaded), 1);
    }

    #[test]
    fn every_model_starts_missing_without_a_data_directory() {
        let statuses = SpeechModels::default().statuses();
        assert_eq!(statuses.len(), SpeechModel::ALL.len());
        assert!(
            statuses
                .iter()
                .all(|status| status.state == ModelState::Missing)
        );
    }

    #[test]
    fn a_model_that_is_not_there_says_so() {
        let models = SpeechModels::default();
        let dir = tempfile::tempdir().unwrap();
        models.set_dir(dir.path().to_path_buf());
        let Err(error) = models.load(SpeechModel::ParakeetTdtV3) else {
            panic!("a missing model loaded");
        };
        assert!(error.contains("not downloaded"), "{error}");
        assert_eq!(models.remove(SpeechModel::ParakeetTdtV3), Ok(()));
    }

    #[test]
    fn a_model_on_its_way_is_not_removed() {
        let models = SpeechModels::default();
        let dir = tempfile::tempdir().unwrap();
        models.set_dir(dir.path().to_path_buf());
        let model = SpeechModel::ParakeetTdtV3;
        let partial = models.partial(model).unwrap();
        std::fs::write(&partial, b"half").unwrap();
        locked(&models.active).insert(model, ModelState::Downloading { received: 4 });

        assert_eq!(models.remove(model), Err(Removal::Downloading));
        assert!(partial.is_file());
        let state = models
            .statuses()
            .into_iter()
            .find(|status| status.model == model)
            .map(|status| status.state);
        assert_eq!(state, Some(ModelState::Downloading { received: 4 }));
    }
}
