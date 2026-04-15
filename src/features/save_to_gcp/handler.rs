//! HTTP Download Handler for GCP Storage
//!
//! This module provides the core download logic for the `save_to_gcp` feature.
//! It orchestrates the data transport layer, GCP storage operations, and progress tracking.

use std::path::PathBuf;
use super::cli::GcpArgs;
use crate::shared::errors::CliantError;
use crate::shared::fs::FsOps;
use crate::shared::fs::gcp::GcpFsBuilder;
use crate::shared::network::factory::{handle_transport};
use crate::shared::progress_tracker::{CliProgressTracker, ProgressTracker};
use anyhow::{Context, Result};
use bytes::Bytes;
use tokio::time;
use tokio_stream::{StreamExt, Stream};
use tracing::{debug, error, info, instrument, trace};
use url::Url;

#[instrument(name = "handle_gcp_download", fields(args = %args.local_args.url), skip(args))]
pub async fn handle(args: GcpArgs) -> Result<()> {
    let local_args = args.local_args;
    let url = local_args.url;
    let http_args = local_args.http_args;
    let output_path = local_args.output;

    // Initialize transport layer
    let transport = handle_transport(http_args, local_args.transport).await?;

    // Retrieve remote file metadata and initialize tracking
    let stream_result = transport.receive_data(url.clone()).await;
    let total_bytes = transport.total_bytes(url.clone()).await?;
    
    // For GCP, we use the output path as the object name in the bucket
    let object_name = output_path
        .as_ref()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("downloaded_file")
        .to_string();

    let tracker = CliProgressTracker::new(total_bytes, Some(PathBuf::from(object_name.clone())))?;

    // Create GCP filesystem writer
    let fs_writer = GcpFsBuilder::new()
        .bucket(args.gcp_bucket)
        .credentials(args.gcp_credentials.unwrap_or_default())
        .build(object_name)
        .await?;

    write_to_io(url, Some(output_path), stream_result, fs_writer, tracker).await?;

    Ok(())
}

async fn write_to_io<H>(
    url: Url,
    file_path: Option<PathBuf>,
    stream_result: Result<impl Stream<Item = Result<Bytes, CliantError>> + Unpin, CliantError>,
    writer_handle: H,
    tracker: CliProgressTracker,
) -> Result<()>
where
    H: FsOps,
{
    match stream_result {
        Ok(mut stream) => {
            info!("Starting download stream to GCP...");
            let instant = time::Instant::now();
            while let Some(bytes) = stream.try_next().await? {
                let bytes_size = bytes.len();
                tracker.update(bytes_size).await;
                trace!(
                    "Writing {} bytes to {:?} ...",
                    bytes_size,
                    file_path.clone().unwrap_or_else(|| "GCP Object".into())
                );
                writer_handle.append_bytes(bytes).await?;
            }
            let elapsed = instant.elapsed();
            info!(
                "Download streaming completed to GCP in {} secs or {} ms .",
                elapsed.as_secs(),
                elapsed.as_millis()
            );
            writer_handle.close_handle().await;
        }
        Err(err) => {
            error!("Failed to stream data from {}: {}", url, err);
            writer_handle.close_handle().await;
            return Err(err).context(format!("Failed to download from {url}"));
        }
    }

    tracker.finish().await;
    Ok(())
}
