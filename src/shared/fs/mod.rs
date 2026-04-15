#[cfg(feature="local")]
pub mod local;

#[cfg(feature="gcp")]
pub mod gcp;

use bytes::Bytes;

use crate::shared::errors::CliantError;

pub trait FsOps{
    async fn append_bytes(&self,bytes:Bytes)->Result<(),CliantError>;
    async fn close_handle(&self);
} 
