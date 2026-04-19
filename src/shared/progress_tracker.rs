use std::{path::PathBuf, sync::Arc};
use colored::Colorize;
use indicatif::{ProgressBar, ProgressStyle};
use tokio::sync::RwLock;
use tracing::info;

use crate::shared::errors::CliantError;



/// Trait for progress tracking that any UI/interface can implement
/// This allows decoupling download logic from specific UI implementations (indicatif, GUI, web, etc.)
pub trait ProgressTracker: Send + Sync {
    ///Implement start functionality,initialization or logic here.
    async fn start(&self);
    /// Update progress with bytes written for a specific part/chunk
    async fn update(&self,bytes_written: usize);

    /// Mark entire download as complete
    async fn finish(&self);
}

pub struct CliProgressTracker {
    progress_bar: Arc<RwLock<ProgressBar>>,
    download_path:Option<PathBuf>,
    download_name:String,
    total_bytes: Option<usize>,
}
impl CliProgressTracker {
    // Create a new progress tracker
    /// # Parameters
    /// * `total_bytes` - Total size of the download in bytes
    /// * `dowload_path` - Path to the download.
    pub fn new(total_bytes: Option<usize>,download_path:Option<PathBuf>) -> Result<Self,CliantError> {
        let progress = ProgressBar::new(total_bytes.unwrap_or(0) as u64);
        progress.set_style(ProgressStyle::with_template("[{elapsed_precise}] {bar:40.cyan/blue} {bytes}/{total_bytes} ({bytes_per_sec}) \n\n {msg}")
    .unwrap_or_else(|_| ProgressStyle::default_bar())
    .progress_chars("##-"));
        let download_name = download_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|name| name.to_str())
            .unwrap_or("Unknown")
            .to_string();
        Ok(Self {
            progress_bar: Arc::new(RwLock::new(progress)),
            download_path,
            download_name,
            total_bytes,
        })
    }
}

impl ProgressTracker for CliProgressTracker {
    
    async fn update(&self,bytes_written: usize){
        let progress = self.progress_bar.write().await;
        progress.inc(bytes_written as u64);
    }
    
    async fn finish(&self) {
        // Prepare completion message before acquiring lock
        let colored_string = format!(
            "\n Download '{}' Completed.\n File path: {}\n",
            self.download_name,
            self.download_path.clone().unwrap_or("".into()).display()
        )
        .purple();

        // Acquire lock only for finish operation
        {
            let progress_bar = self.progress_bar.read().await;
            progress_bar.finish_and_clear();
            progress_bar.finish_with_message(colored_string.to_string());
        }

        // Log after releasing lock to prevent contention
        info!(
            total_bytes = self.total_bytes,
            download_name = self.download_name,
            download_path = ?self.download_path,
            "Download completed successfully"
        );
    }
    
    async fn start(&self) {
        info!("Starting download of: {}", self.download_name);
        let progress = self.progress_bar.read().await;
        progress.reset();
    }
}
