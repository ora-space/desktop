//! The skills of this computer. Their uploads end when the test says so, or are real ones.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use ora_remote::{CallError, HelperLink};
use ora_remote_protocol::RemotePath;
use ora_remote_tools::{
    SkillDirectory, SkillPackage, SkillProblem, Skills, UploadProgress, upload,
};
use tempfile::TempDir;
use tokio::sync::{mpsc, oneshot, watch};

use crate::agent::OneServer;
use crate::harness::{PATIENCE, TestResult};

pub type Delivered = Result<RemotePath, CallError>;

type Read = Result<SkillPackage, SkillProblem>;

pub struct Shelf {
    skills: Mutex<HashMap<String, Read>>,
    uploads_for_real: AtomicBool,
    begin: mpsc::UnboundedSender<Upload>,
    begun: tokio::sync::Mutex<mpsc::UnboundedReceiver<Upload>>,
}

/// An upload that has begun.
pub struct Upload {
    end: oneshot::Sender<Delivered>,
    progress: watch::Sender<Option<UploadProgress>>,
}

impl Upload {
    pub fn advance(&self, progress: UploadProgress) {
        self.progress.send_replace(Some(progress));
    }

    pub fn end(self, delivered: Delivered) -> TestResult {
        self.end
            .send(delivered)
            .map_err(|_| "nobody waits for the upload".into())
    }
}

impl Default for Shelf {
    fn default() -> Self {
        let (begin, begun) = mpsc::unbounded_channel();
        Self {
            skills: Mutex::default(),
            uploads_for_real: AtomicBool::default(),
            begin,
            begun: tokio::sync::Mutex::new(begun),
        }
    }
}

impl Shelf {
    pub fn put(&self, id: &str, read: Read) {
        self.skills
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_owned(), read);
    }

    pub fn upload_for_real(&self) {
        self.uploads_for_real.store(true, Ordering::Relaxed);
    }

    /// Installs a skill that has only instructions.
    pub fn install(&self, id: &str, name: &str, instructions: &str) -> TestResult {
        let directory = TempDir::new()?;
        std::fs::write(directory.path().join("SKILL.md"), instructions)?;
        let package = SkillDirectory::examine(directory.path())?.read(name.to_owned())?;
        self.put(id, Ok(package));
        Ok(())
    }

    /// The next upload that begins.
    pub async fn upload(&self) -> TestResult<Upload> {
        let mut begun = self.begun.lock().await;
        let upload = tokio::time::timeout(PATIENCE, begun.recv()).await?;
        Ok(upload.ok_or("no upload")?)
    }

    /// Whether an upload has begun that nobody asked about.
    pub async fn is_uploading(&self) -> bool {
        !self.begun.lock().await.is_empty()
    }
}

impl Skills for OneServer {
    async fn package(&self, id: &str) -> Result<SkillPackage, SkillProblem> {
        self.shelf
            .skills
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
            .unwrap_or(Err(SkillProblem::Removed))
    }

    async fn deliver(
        &self,
        link: &HelperLink,
        package: &SkillPackage,
        progress: &watch::Sender<Option<UploadProgress>>,
    ) -> Delivered {
        if self.shelf.uploads_for_real.load(Ordering::Relaxed) {
            return upload(link, package, progress).await;
        }
        let (end, ended) = oneshot::channel();
        let _ = self.shelf.begin.send(Upload {
            end,
            progress: progress.clone(),
        });
        ended.await.unwrap_or(Err(CallError::Lost))
    }
}
