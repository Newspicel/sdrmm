//! A model file fetched into a `.part` beside its home, picking up where the last try stopped.

use std::{io::ErrorKind, path::Path, time::Duration};

use reqwest::{Client, Response, StatusCode, header};
use sdrmm_wire::ModelArtifact;
use sha2::{Digest, Sha256};
use tokio::{
    fs::{File, OpenOptions},
    io::{AsyncReadExt, AsyncWriteExt},
};

/// How often a broken download is picked up again before it counts as failed.
pub(super) struct Retry {
    pub(super) attempts: u32,
    pub(super) pause: Duration,
}

pub(super) struct Download<'a> {
    pub(super) client: &'a Client,
    pub(super) url: &'a str,
    pub(super) partial: &'a Path,
    pub(super) artifact: ModelArtifact,
}

enum Attempt {
    Done,
    Broken(String),
}

impl Download<'_> {
    /// Fills `partial` to the artifact's size and checks its sum. A broken try keeps its bytes,
    /// so the next try, or the next download, asks only for the rest.
    pub(super) async fn run(
        &self,
        retry: &Retry,
        mut progress: impl FnMut(u64),
    ) -> Result<(), String> {
        let mut last = String::new();
        for attempt in 0..retry.attempts.max(1) {
            if attempt > 0 {
                tokio::time::sleep(retry.pause).await;
            }
            match self.attempt(&mut progress).await? {
                Attempt::Done => return self.verify().await,
                Attempt::Broken(error) => {
                    tracing::info!(url = self.url, %error, "model download broke off");
                    last = error;
                }
            }
        }
        Err(last)
    }

    async fn attempt(&self, progress: &mut impl FnMut(u64)) -> Result<Attempt, String> {
        let offset = self.resume_offset().await?;
        if offset == self.artifact.bytes {
            return Ok(Attempt::Done);
        }
        let mut request = self.client.get(self.url);
        if offset > 0 {
            request = request.header(header::RANGE, format!("bytes={offset}-"));
        }
        let mut response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                return Ok(Attempt::Broken(format!(
                    "could not reach {}: {error}",
                    self.url
                )));
            }
        };
        let (mut file, received) = match response.status() {
            StatusCode::PARTIAL_CONTENT if range_start(&response) == Some(offset) => {
                (self.append().await?, offset)
            }
            StatusCode::OK => (self.restart().await?, 0),
            StatusCode::PARTIAL_CONTENT | StatusCode::RANGE_NOT_SATISFIABLE => {
                self.restart().await?;
                return Ok(Attempt::Broken("the server could not resume".into()));
            }
            status => return Err(format!("{} answered {status}", self.url)),
        };
        progress(received);
        let streamed = self
            .stream(&mut response, &mut file, received, progress)
            .await;
        file.flush().await.map_err(|error| error.to_string())?;
        streamed
    }

    async fn stream(
        &self,
        response: &mut Response,
        file: &mut File,
        mut received: u64,
        progress: &mut impl FnMut(u64),
    ) -> Result<Attempt, String> {
        loop {
            let chunk = match response.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(error) => return Ok(Attempt::Broken(format!("download broke off: {error}"))),
            };
            received += chunk.len() as u64;
            if received > self.artifact.bytes {
                self.discard().await;
                return Err("download is larger than expected".into());
            }
            file.write_all(&chunk)
                .await
                .map_err(|error| error.to_string())?;
            progress(received);
        }
        Ok(if received == self.artifact.bytes {
            Attempt::Done
        } else {
            Attempt::Broken("download ended early".into())
        })
    }

    async fn resume_offset(&self) -> Result<u64, String> {
        match tokio::fs::metadata(self.partial).await {
            Ok(meta) if meta.len() <= self.artifact.bytes => Ok(meta.len()),
            Ok(_) => Ok(0),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(0),
            Err(error) => Err(format!("{}: {error}", self.partial.display())),
        }
    }

    async fn append(&self) -> Result<File, String> {
        OpenOptions::new()
            .append(true)
            .open(self.partial)
            .await
            .map_err(|error| format!("{}: {error}", self.partial.display()))
    }

    async fn restart(&self) -> Result<File, String> {
        File::create(self.partial)
            .await
            .map_err(|error| format!("{}: {error}", self.partial.display()))
    }

    async fn verify(&self) -> Result<(), String> {
        let sum = sha256_of(self.partial)
            .await
            .map_err(|error| format!("{}: {error}", self.partial.display()))?;
        if sum == self.artifact.sha256 {
            return Ok(());
        }
        self.discard().await;
        Err("download does not match its checksum".into())
    }

    async fn discard(&self) {
        if let Err(error) = tokio::fs::remove_file(self.partial).await {
            tracing::warn!(path = %self.partial.display(), %error, "could not remove a bad download");
        }
    }
}

fn range_start(response: &Response) -> Option<u64> {
    response
        .headers()
        .get(header::CONTENT_RANGE)?
        .to_str()
        .ok()?
        .strip_prefix("bytes ")?
        .split('-')
        .next()?
        .parse()
        .ok()
}

async fn sha256_of(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path).await?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(hex(&digest.finalize()))
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests;
