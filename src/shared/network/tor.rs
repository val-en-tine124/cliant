
use crate::shared::{errors::CliantError, network::DataTransport};

use super::config::HttpArgs;
use bytes::Bytes;
use tokio_stream::{Stream, StreamExt, wrappers::ReceiverStream};
use tokio::{io::{AsyncRead, AsyncWrite}, sync::mpsc::channel};
use anyhow::{Result,Context};
use tracing::{Span, debug, error, info, instrument, warn};
use url::Url;
use std::{sync::Arc, time::Duration};

use arti_client::{config::TorClientConfig, TorClient};
use http_body_util::{BodyExt, Empty};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use tor_rtcompat::PreferredRuntime;
use rustls::ClientConfig;
use rustls_pki_types::ServerName;
use tokio::io::AsyncWriteExt;
use tokio_rustls::TlsConnector;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const CHANNEL_BUFFER_SIZE: usize = 256;

pub struct TorAdapter{
    tor_client:TorClient<PreferredRuntime>,
        timeout: Duration,
}

impl TorAdapter{
    /// Create a new TorAdapter with default timeout (30 seconds)
    #[instrument(name = "new_tor_http_adapter")]
    pub async fn new() -> Result<Self,CliantError> {
        info!("Creating new TorAdapter with default timeout");
        let tor_client = Self::bootstrap_tor(DEFAULT_TIMEOUT).await?;
        
        Ok(Self{
            tor_client,
            timeout:DEFAULT_TIMEOUT,
        })
    }

    ///Helper function to bootstrap tor.
    async fn bootstrap_tor(timeout:Duration)->Result<TorClient<PreferredRuntime> ,CliantError>{
            // ── 1. Bootstrap a Tor client ─────────────────────────────────────────
        
        info!("Bootstrapping Tor client");
        let tor_config = TorClientConfig::default();
        let tor_client: TorClient<PreferredRuntime> = tokio::time::timeout(timeout, TorClient::create_bootstrapped(tor_config))
            .await
            .map_err(|_| {
                error!("Tor client bootstrap timeout after {:?}", timeout);
                CliantError::TorClient("Tor bootstrap timeout".to_string())
            })?
            .map_err(|e| {
                error!("Failed to bootstrap Tor client: {}", e);
                CliantError::TorClient(format!("Tor bootstrap failed: {}", e))
            })?;

        debug!("Tor client bootstrapped successfully");  
        Ok(tor_client)
    }

    /// Create a new TorAdapter with custom timeout
    #[instrument(name = "new_tor_http_adapter_with_timeout", skip(timeout))]
    pub async fn with_timeout(timeout: Duration) -> Result<Self,CliantError> {
        info!("Creating new TorAdapter with timeout: {:?}", timeout);
        let tor_client = Self::bootstrap_tor(timeout).await?;
        
        Ok(Self {timeout, tor_client })
    }

    /// Build a rustls `ClientConfig` that trusts the standard Web PKI root CAs
    /// (via the `webpki-roots` crate — no system-store dependency).
    #[instrument(name = "build_tls_config")]
    fn tls_config() -> Arc<ClientConfig> {
        debug!("Building TLS configuration with webpki root certificates");
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

        Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    }

   


}

// #[tokio::test]
// async fn test_tor_data_transport()->Result<()>{
//     let tor=TorAdapter::new().await?;
//     let source = Url::parse("http://speedtest.tele2.net/1MB.zip")?;
//     let size = tor.total_bytes(source.clone()).await?;
//     println!("Size of download is {}",size.unwrap_or(0));
//     assert_eq!(Some(1024),size);
//     let mut data_stream=tor.receive_data(source).await?;
//     while let Some(chunk) = data_stream.next().await{
//         match chunk{
//             Ok(value) => println!("{value:?}"),
//             Err(err)=> println!("Err while recieving chunk {err}"),
//         }
//     }

//     Ok(())
// }