//! Hintergrund-Threads: Import, Analysen und Exporte blockieren die Oberfläche nicht.

use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

use anyhow::anyhow;
use eframe::egui;

use super::source::SourceInfo;
use super::state::LoadedData;
use crate::acceptance::TestReport;
use crate::data::{Channel, Dataset, TableConfig};
use crate::locale::Language;
use crate::report::AnalysisOutput;

pub enum Output {
    Results {
        revision: Arc<()>,
        items: Vec<AnalysisOutput>,
        source: Arc<SourceInfo>,
    },
    Loaded(Box<LoadedData>),
    TableConverted {
        revision: Arc<()>,
        config: TableConfig,
        dataset: Box<Dataset>,
    },
    Imc3Preview(PathBuf, Vec<crate::io::imc3::ChannelPreview>),
    /// Neuer Kanal für die Datenversion, aus der er berechnet wurde.
    NewChannel {
        revision: Arc<()>,
        channel: Box<Channel>,
        result: Option<AnalysisOutput>,
        source: Arc<SourceInfo>,
    },
    Exported(PathBuf),
    ReportExported {
        path: PathBuf,
        version: u64,
    },
    ReportPreview(String),
    TestEvaluated(Arc<TestReport>),
}

pub struct Finished {
    pub job_id: u64,
    pub title: String,
    pub result: anyhow::Result<Output>,
    pub seconds: f64,
}

/// Gleichzeitig laufende Importe: jeder hält die vollständige Messung im Speicher.
const MAX_IMPORTS: usize = 2;

type Job = Box<dyn FnOnce() -> anyhow::Result<Output> + Send>;

struct QueuedImport {
    ctx: egui::Context,
    job_id: u64,
    title: String,
    language: Language,
    job: Job,
}

pub struct Worker {
    tx: Sender<Finished>,
    rx: Receiver<Finished>,
    pub running: Vec<String>,
    next_job_id: u64,
    waiting_imports: VecDeque<QueuedImport>,
    running_imports: Vec<u64>,
}

impl Default for Worker {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            tx,
            rx,
            running: vec![],
            next_job_id: 0,
            waiting_imports: VecDeque::new(),
            running_imports: vec![],
        }
    }
}

impl Worker {
    pub fn spawn(&mut self, ctx: &egui::Context, title: impl Into<String>, job: impl FnOnce() -> anyhow::Result<Output> + Send + 'static) -> u64 {
        let job_id = self.take_job_id();
        self.start(ctx.clone(), job_id, title.into(), Language::current(), Box::new(job));
        job_id
    }

    /// Importe laufen nacheinander mit höchstens [`MAX_IMPORTS`] gleichzeitig.
    pub fn enqueue_import(&mut self, ctx: &egui::Context, title: impl Into<String>, job: impl FnOnce() -> anyhow::Result<Output> + Send + 'static) -> u64 {
        let job_id = self.take_job_id();
        self.waiting_imports.push_back(QueuedImport {
            ctx: ctx.clone(),
            job_id,
            title: title.into(),
            language: Language::current(),
            job: Box::new(job),
        });
        self.start_imports();
        job_id
    }

    pub fn waiting_imports(&self) -> usize {
        self.waiting_imports.len()
    }

    #[cfg(test)]
    pub fn skip_job_ids(&mut self, count: u64) {
        self.next_job_id += count;
    }

    fn take_job_id(&mut self) -> u64 {
        let job_id = self.next_job_id;
        self.next_job_id = self.next_job_id.wrapping_add(1);
        job_id
    }

    fn start_imports(&mut self) {
        while self.running_imports.len() < MAX_IMPORTS
            && let Some(import) = self.waiting_imports.pop_front()
        {
            self.running_imports.push(import.job_id);
            self.start(import.ctx, import.job_id, import.title, import.language, import.job);
        }
    }

    fn start(&mut self, ctx: egui::Context, job_id: u64, title: String, language: Language, job: Job) {
        self.running.push(title.clone());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            language.set();
            let t = Instant::now();
            let result = std::panic::catch_unwind(AssertUnwindSafe(job)).unwrap_or_else(|p| {
                let msg = p
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default();
                Err(anyhow!(tr_fmt!("Interner Fehler: {msg}", "Internal error: {msg}")))
            });
            let _ = tx.send(Finished {
                job_id,
                title,
                result,
                seconds: t.elapsed().as_secs_f64(),
            });
            ctx.request_repaint();
        });
    }

    pub fn poll(&mut self) -> Vec<Finished> {
        let done: Vec<Finished> = self.rx.try_iter().collect();
        for f in &done {
            if let Some(i) = self.running.iter().position(|t| *t == f.title) {
                self.running.remove(i);
            }
            self.running_imports.retain(|id| *id != f.job_id);
        }
        self.start_imports();
        done
    }

    pub fn busy(&self) -> bool {
        !self.running.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn at_most_two_imports_run_and_the_rest_wait_in_order() {
        let mut worker = Worker::default();
        let ctx = egui::Context::default();
        let (started_tx, started) = channel();
        let mut release = Vec::new();
        for number in 0..4 {
            let (resume, wait) = channel::<()>();
            let started_tx = started_tx.clone();
            release.push(resume);
            let id = worker.enqueue_import(&ctx, format!("import {number}"), move || {
                started_tx.send(number)?;
                wait.recv()?;
                anyhow::bail!("done")
            });
            assert_eq!(id, number);
        }
        let timeout = Duration::from_secs(5);
        let mut first = [started.recv_timeout(timeout).unwrap(), started.recv_timeout(timeout).unwrap()];
        first.sort_unstable();
        assert_eq!(first, [0, 1]);
        assert_eq!((worker.running.len(), worker.waiting_imports()), (2, 2));
        assert!(started.try_recv().is_err());
        release[1].send(()).unwrap();
        while worker.waiting_imports() == 2 {
            worker.poll();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(started.recv_timeout(timeout).unwrap(), 2);
        assert_eq!((worker.running.len(), worker.waiting_imports()), (2, 1));
    }

    #[test]
    fn pending_jobs_keep_the_language_chosen_when_started() {
        std::thread::spawn(|| {
            Language::English.set();
            let mut worker = Worker::default();
            let ctx = egui::Context::default();
            let (resume, wait) = channel();
            worker.spawn(&ctx, "test", move || {
                wait.recv()?;
                anyhow::bail!(tr!("Deutsche Meldung", "English message"));
            });
            Language::German.set();
            resume.send(()).unwrap();
            let finished = worker.rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(matches!(finished.result, Err(error) if error.to_string() == "English message"));
            assert_eq!(Language::current(), Language::German);
        })
        .join()
        .unwrap();
    }
}
