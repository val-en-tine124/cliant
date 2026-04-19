use anyhow::Result;
use clap::ValueEnum;

use crate::shared::network::DataTransport;

// Conditional imports based on feature combinations
#[cfg(feature = "local")]
use super::http::HttpAdapter;

#[cfg(feature = "tor")]
use crate::shared::network::tor::TorAdapter;

#[cfg(any(feature = "tor", feature = "local"))]
use crate::shared::network::config::HttpArgs;

// TransportType enum - variants depend on enabled features
#[cfg(all(feature = "local", feature = "tor"))]
#[derive(Debug, ValueEnum, Clone)]
pub enum TransportType {
    Http,
    Tor,
}

#[cfg(all(feature = "local", not(feature = "tor")))]
#[derive(Debug, ValueEnum, Clone)]
pub enum TransportType {
    Http,
}

#[cfg(all(not(feature = "local"), feature = "tor"))]
#[derive(Debug, ValueEnum, Clone)]
pub enum TransportType {
    Tor,
}

impl TransportType {
    /// Get the default transport based on enabled features
    #[cfg(all(feature = "local", feature = "tor"))]
    pub fn default_transport() -> Self {
        TransportType::Http
    }

    #[cfg(all(feature = "local", not(feature = "tor")))]
    pub fn default_transport() -> Self {
        TransportType::Http
    }

    #[cfg(all(not(feature = "local"), feature = "tor"))]
    pub fn default_transport() -> Self {
        TransportType::Tor
    }
}

// Handler function for local + tor
#[cfg(all(feature = "local", feature = "tor"))]
pub async fn handle_transport(
    http_args: HttpArgs,
    transport_type: TransportType,
) -> Result<Box<dyn DataTransport>> {
    match transport_type {
        TransportType::Http => {
            let adapter = HttpAdapter::new(http_args)?;
            Ok(Box::new(adapter))
        }
        TransportType::Tor => {
            let adapter = TorAdapter::new().await?;
            Ok(Box::new(adapter))
        }
    }
}

// Handler function for local only
#[cfg(all(feature = "local", not(feature = "tor")))]
pub async fn handle_transport(
    http_args: HttpArgs,
    transport_type: TransportType,
) -> Result<Box<dyn DataTransport>> {
    match transport_type {
        TransportType::Http => {
            let adapter = HttpAdapter::new(http_args)?;
            Ok(Box::new(adapter) as Box<dyn DataTransport>)
        }
    }
}

// Handler function for tor only
#[cfg(all(not(feature = "local"), feature = "tor"))]
pub async fn handle_transport(
    _http_args: HttpArgs,
    transport_type: TransportType,
) -> Result<Box<dyn DataTransport>> {
    match transport_type {
        TransportType::Tor => {
            let adapter = TorAdapter::new().await?;
            Ok(Box::new(adapter) as Box<dyn DataTransport>)
        }
    }
}