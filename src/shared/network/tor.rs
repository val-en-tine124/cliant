
use crate::shared::{errors::CliantError, network::DataTransport};

use super::config::HttpArgs;
use bytes::Bytes;
use tokio_stream::{Stream, wrappers::ReceiverStream};
use tokio::sync::mpsc::channel;
use anyhow::Result;
use tracing::{instrument,debug};
use url::Url;
pub struct TorAdapter;

impl TorAdapter{
    #[instrument(name="new_tor_http_adapter",fields(config=format!("{:?}\n", http_args,)))]
    pub fn new() -> Self {
        
        Self
    }
}

impl DataTransport for TorAdapter {
    async fn receive_data(&self,source:Url) -> Result<impl Stream<Item = Result<Bytes,CliantError>>+Unpin,CliantError>;
    async fn total_bytes(&self,source:Url)->Result<Option<usize>,CliantError> ;


}