use anyhow::Result;
use clap::ValueEnum;

use crate::shared::network::DataTransport;


#[cfg(feature="local")]
use super::http::HttpAdapter;

#[cfg(any(feature="tor",feature="locaL"))]
use crate::shared::network::config::HttpArgs;
#[cfg(feature="tor")]
use crate::shared::network::tor::TorAdapter;

#[derive(Debug,ValueEnum,Clone)]
pub enum TransportType{
    #[cfg(feature="local")]
    Http,
    #[cfg(feature="tor")]
    Tor,
}

impl TransportType {
    /// Get the default transport based on enabled features
    pub fn default_transport() -> Self {
        #[cfg(feature="local")]
        {
            TransportType::Http
        }
        #[cfg(all(feature="tor", not(feature="local")))]
        {
            TransportType::Tor
        }
    }
}

#[cfg(any(feature="local", feature="tor"))]
pub async fn handle_transport(
    http_args: HttpArgs,
    transport_type: TransportType,
) -> Result<Box<dyn DataTransport>> {
    match transport_type {
        #[cfg(feature="local")]
        TransportType::Http => {
            let adapter = HttpAdapter::new(http_args)?;
            Ok(Box::new(adapter) as Box<dyn DataTransport>)
        }
        
        #[cfg(feature="tor")]
        TransportType::Tor => {
            let adapter = TorAdapter::new().await?;
            Ok(Box::new(adapter) as Box<dyn DataTransport>)
        }
    }
}