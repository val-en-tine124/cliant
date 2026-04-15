use bytes::Bytes;
use opendal::{Operator, Writer, services};
use std::sync::Arc;
use tokio::sync::Mutex;
use tracing::{debug, error, instrument, trace};

use crate::shared::{errors::CliantError, fs::FsOps};

pub struct GcpFsBuilder {
    bucket: Option<String>,
    credentials_path: Option<String>,
}

impl GcpFsBuilder {
    pub fn new() -> Self {
        Self {
            bucket: None,
            credentials_path: None,
        }
    }

    pub fn bucket(mut self, value: String) -> Self {
        self.bucket = Some(value);
        self
    }

    pub fn credentials(mut self, value: String) -> Self {
        self.credentials_path = Some(value);
        self
    }

    pub async fn build(self, object_path: String) -> Result<GcpFs, CliantError> {
        let bucket = self.bucket.ok_or_else(|| {
            CliantError::ParseError("GCP Bucket name must be provided.".into())
        })?;

        let mut builder = services::Gcs::default().bucket(bucket);

        if let Some(creds) = self.credentials_path {
            builder = builder.credential_path(creds);
        }

        let op = Operator::new(builder)
            .map_err(|err| CliantError::Io(err.into()))?
            .finish();

        let writer = op
            .writer_with(object_path)
            .chunk(4 * 1024 * 1024)
            .append(false)
            .await
            .map_err(|err| CliantError::Io(err.into()))?;

        op.with_current_subscriber();

        Ok(GcpFs {
            writer: Arc::new(Mutex::new(writer)),
        })
    }
}

pub struct GcpFs {
    writer: Arc<Mutex<Writer>>,
}

impl FsOps for GcpFs {
    #[tracing::instrument(name = "append_bytes_to_gcp", skip(self, bytes))]
    async fn append_bytes(&self, bytes: Bytes) -> Result<(), CliantError> {
        let byte_length = bytes.len();
        trace!("Writing bytes of length {} to GCP object ...", byte_length);
        let _ = self.writer.lock().await.write(bytes).await;
        trace!("Wrote {} successfully to GCP.", byte_length);
        Ok(())
    }

    #[tracing::instrument(name = "close_gcp_handle", skip(self))]
    async fn close_handle(&self) {
        let mut writer = self.writer.lock().await;
        debug!("Closing GCP handle, flushing buffers...");
        if let Err(err) = writer.close().await {
            error!(
                "Can't close GCP writer: {err}"
            );
        }
    }
}
