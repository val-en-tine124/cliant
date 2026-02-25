use std::pin::Pin;

use crate::shared::errors::CliantError;
use anyhow::Result;
use async_trait::async_trait;
use bytes::Bytes;
use tokio_stream::Stream;
use url::Url;

#[cfg(feature = "local")]
pub mod http;

pub mod config;
pub mod factory;

#[cfg(feature = "tor")]
pub mod tor;

type BoxedStream = Pin<Box<dyn Stream<Item = Result<Bytes, CliantError>>>>; // Use BoxedStream to make this trait async compatible.

#[async_trait] // Use async_trait to make trait dyn compatible
pub trait DataTransport: Send + Sync {
    async fn receive_data(
        &self, // Avoid self in method for dyn compatibility use &self and &mut self instead.
        source: Url,
    ) -> Result<
        BoxedStream,
        CliantError,
    >;
    async fn total_bytes(
        &self,
        source: Url,
    ) -> Result<Option<usize>, CliantError>;
}
