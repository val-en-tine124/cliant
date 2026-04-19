
use crate::shared::{errors::CliantError, network::DataTransport};

use super::config::HttpArgs;
use async_trait::async_trait;
use bytes::Bytes;
use tokio_stream::{Stream, StreamExt, wrappers::ReceiverStream};
use tokio::{io::{AsyncRead, AsyncWrite}, sync::mpsc::channel};
use anyhow::{Result,Context};
use tracing::{Span, debug, error, info, instrument, warn};
use url::Url;
use std::{sync::Arc, time::Duration};

use arti_client::{DataStream, TorClient, config::TorClientConfig};
use http_body_util::{BodyExt, Empty};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use tor_rtcompat::PreferredRuntime;
use rustls::ClientConfig;
use tokio_rustls::client::TlsStream;
use rustls_pki_types::ServerName;
use tokio_rustls::TlsConnector;

use crate::shared::network::BoxedStream;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(350); // Make the tor bootstrap timeout explicit, to prevent early timeout.
const CHANNEL_BUFFER_SIZE: usize = 256; // Create default  buffer size for backpressure

///This trait has no method and is meant to prevent compiler error msg "two none auto traits in trait object"
trait TorAsyncReadWrite:AsyncRead + AsyncWrite + Unpin + Send{

}

// Implement trait for my types to prevent compiler error msg "two none auto traits in trait object"
impl TorAsyncReadWrite for DataStream{}

impl<T:TorAsyncReadWrite> TorAsyncReadWrite for TlsStream<T>{}

pub struct TorAdapter{
    tor_client:TorClient<PreferredRuntime>,
        timeout: Duration,
}

impl TorAdapter{
    /// Create a new `TorAdapter` with default timeout (30 seconds)
    #[instrument(name = "new_tor_http_adapter")]
    pub async fn new() -> Result<Self,CliantError> {
        info!("Creating new TorAdapter with default timeout...");
        let tor_client = Self::bootstrap_tor(DEFAULT_TIMEOUT).await?;
        
        Ok(Self{
            tor_client,
            timeout:DEFAULT_TIMEOUT,
        })
    }

    ///Helper function to bootstrap tor.
    async fn bootstrap_tor(timeout:Duration)->Result<TorClient<PreferredRuntime> ,CliantError>{
            // ── 1. Bootstrap a Tor client ─────────────────────────────────────────
        
        info!("Bootstrapping Tor client...");
        let tor_config = TorClientConfig::default();
        let tor_client: TorClient<PreferredRuntime> = tokio::time::timeout(timeout, TorClient::create_bootstrapped(tor_config))
            .await
            .map_err(|_| {
                error!("Tor client bootstrap timeout after {:?}", timeout);
                CliantError::TorClient("Tor bootstrap timeout".to_string())
            })?
            .map_err(|e| {
                error!("Failed to bootstrap Tor client: {}", e);
                CliantError::TorClient(format!("Tor bootstrap failed: {e}"))
            })?;

        debug!("Tor client bootstrapped successfully");  
        Ok(tor_client)
    }

    /// Create a new `TorAdapter` with custom timeout
    #[instrument(name = "new_tor_http_adapter_with_timeout", skip(timeout))]
    pub async fn with_timeout(timeout: Duration) -> Result<Self,CliantError> {
        info!("Creating new TorAdapter with timeout: {:?}", timeout);
        let tor_client = Self::bootstrap_tor(timeout).await?;
        
        Ok(Self {tor_client, timeout })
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

    /// Establish a connection through Tor, optionally wrapped in TLS
    #[instrument(
        name = "establish_connection",
        skip(self),
        fields(host = %host, port = port, use_tls = use_tls)
    )]
    async fn establish_connection(
        &self,
        host: &str,
        port: u16,
        use_tls: bool,
    ) -> Result<Box<dyn TorAsyncReadWrite>, CliantError> {
        
        // ── 1. Open Tor circuit to target ────────────────────────────────────
        info!("Opening Tor circuit to {}:{}", host, port);
        let data_stream = tokio::time::timeout(self.timeout, self.tor_client.connect((host, port)))
            .await
            .map_err(|_| {
                error!("Connection timeout to {}:{} after {:?}", host, port, self.timeout);
                CliantError::TorClient(format!("Connection timeout to {host}:{port}"))
            })?
            .map_err(|e| {
                error!("Failed to connect through Tor to {}:{}: {}", host, port, e);
                CliantError::TorClient(format!("Tor connection failed: {e}"))
            })?;

        debug!("Tor circuit established to {}:{}", host, port);

        if use_tls {
            // ── 3. TLS handshake over Tor stream ──────────────────────────────
            info!("Performing TLS handshake with {}...", host);
            let connector = TlsConnector::from(Self::tls_config());

            let server_name = ServerName::try_from(host)
                .map_err(|e| {
                    error!("Invalid server name '{}': {}", host, e);
                    CliantError::TorClient(format!("Invalid server name: {e}"))
                })?
                .to_owned();

            let tls_stream:TlsStream<DataStream> = tokio::time::timeout(self.timeout, connector.connect(server_name, data_stream))
                .await
                .map_err(|_| {
                    error!("TLS handshake timeout with {} after {:?}", host, self.timeout);
                    CliantError::TorClient(format!("TLS handshake timeout with {host}"))
                })?
                .map_err(|e| {
                    error!("TLS handshake failed with {}: {}", host, e);
                    CliantError::TorClient(format!("TLS handshake failed: {e}"))
                })?;

            debug!("TLS handshake completed with {}", host);
            Ok(Box::new(tls_stream))
        } else {
            // ── 3. Plain HTTP (no TLS) ────────────────────────────────────────
            info!("Using plain HTTP connection (no TLS) to {}", host);
            Ok(Box::new(data_stream))
        }
    }

    /// Send an HTTP request and return the response
    #[instrument(
        name = "send_request",
        skip(self, io, body),
        fields(method = %method, uri = %uri, host = %host)
    )]
    async fn send_request<B>(
        &self,
        io: Box<dyn TorAsyncReadWrite>,
        method: Method,
        uri: &str,
        host: &str,
        body: B,
    ) -> Result<hyper::Response<hyper::body::Incoming>, CliantError>
    where
        B: hyper::body::Body + Send + 'static,
        B::Data: Send,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        // ── 4. HTTP/1.1 handshake ─────────────────────────────────────────────
        info!("Establishing HTTP/1.1 connection...");
        let io_wrapped = TokioIo::new(io);
        
        let (mut sender, conn) = tokio::time::timeout(
            self.timeout,
            hyper::client::conn::http1::handshake(io_wrapped)
        )
        .await
        .map_err(|_| {
            error!("HTTP handshake timeout after {:?}", self.timeout);
            CliantError::TorClient("HTTP handshake timeout".to_string())
        })?
        .map_err(|e| {
            error!("HTTP handshake failed: {}", e);
            CliantError::TorClient(format!("HTTP handshake failed: {e}"))
        })?;

        debug!("HTTP/1.1 connection established");

        // Drive the connection in the background
        let span = Span::current();
        tokio::task::spawn(async move {
            let _enter = span.enter();
            match conn.await {
                Ok(()) => debug!("HTTP connection closed cleanly"),
                Err(e) => error!("HTTP connection error: {}", e),
            }
        });

        // ── 5. Send the HTTP request ──────────────────────────────────────────
        info!("Sending {} request to {}", method, uri);
        let req = Request::builder()
            .uri(uri)
            .method(method)
            .header(hyper::header::HOST, host)
            .header(hyper::header::USER_AGENT, "Cliant/0.1.0")
            .header(hyper::header::CONNECTION, "close")
            .body(body)
            .map_err(|e| {
                error!("Failed to build HTTP request: {}", e);
                CliantError::TorClient(format!("Request build failed: {e}"))
            })?;

        let res = tokio::time::timeout(self.timeout, sender.send_request(req))
            .await
            .map_err(|_| {
                error!("Request timeout after {:?}", self.timeout);
                CliantError::TorClient("Request timeout".to_string())
            })?
            .map_err(|e| {
                error!("Failed to send HTTP request: {}", e);
                CliantError::TorClient(format!("Request failed: {e}"))
            })?;

        info!("Response received - Status: {}", res.status());
        debug!("Response headers: {:?}", res.headers());

        if !res.status().is_success() {
            warn!("Non-success HTTP status code: {}", res.status());
        }

        Ok(res)
    }
}

#[async_trait]
impl DataTransport for TorAdapter {
    #[instrument(name = "receive_data", skip(self), fields(url = %source))]
    async fn receive_data(
        &self,
        source: Url,
    ) -> Result<
        BoxedStream,
        CliantError,
    > {
        info!("Starting data download from {}", source);

        let host = source
            .domain()
            .context(format!("URL '{source}' has no domain component"))?;

        let use_tls = source.scheme() == "https";
        let port = if use_tls { 443u16 } else { 80u16 };

        debug!(
            "Connection parameters - Host: {}, Port: {}, TLS: {}",
            host, port, use_tls
        );

        // Establish connection (HTTP or HTTPS)
        let io = self.establish_connection(host, port, use_tls).await?;

        // Send GET request
        let res = self
            .send_request(io, Method::GET, source.as_str(), host, Empty::<Bytes>::new())
            .await?;

        // ── 6. Stream the response body ───────────────────────────────────────
        let mut body = res.into_body();
        let (tx, rx) = channel(CHANNEL_BUFFER_SIZE);

        // Spawn task to stream the body (prevents channel from closing early)
        let span = Span::current();
        tokio::spawn(async move {
            let _enter = span.enter();
            let mut total_bytes = 0usize;
            let mut chunk_count = 0usize;

            while let Some(frame_result) = body.frame().await {
                match frame_result {
                    Ok(frame) => {
                        // Only process data frames
                        if let Some(data) = frame.data_ref() {
                            total_bytes += data.len();
                            chunk_count += 1;
                            
                            if chunk_count.is_multiple_of(100) {
                                debug!(
                                    "Received {} chunks, {} bytes total",
                                    chunk_count, total_bytes
                                );
                            }

                            // Send chunk to receiver
                            if tx.send(Ok(data.clone())).await.is_err() {
                                warn!("Receiver dropped, stopping stream");
                                break;
                            }
                        }
                    }
                    Err(e) => {
                        error!("Frame receive error: {}", e);
                        let _ = tx
                            .send(Err(CliantError::TorClient(format!("Frame error: {e}"))))
                            .await;
                        break;
                    }
                }
            }

            info!(
                "Data stream completed - Total: {} bytes in {} chunks",
                total_bytes, chunk_count
            );
        });

        Ok(Box::pin(ReceiverStream::new(rx)))
    }
    #[instrument(name = "total_bytes", skip(self), fields(url = %source))]
    async fn total_bytes(&self, source: Url) -> Result<Option<usize>, CliantError> {
        info!("Fetching content length from {}", source);

        let host = source
            .domain()
            .context(format!("URL '{source}' has no domain component"))?;

        let use_tls = source.scheme() == "https";
        let port = if use_tls { 443u16 } else { 80u16 };

        debug!(
            "Connection parameters - Host: {}, Port: {}, TLS: {}",
            host, port, use_tls
        );

        // Establish connection (HTTP or HTTPS)
        let io = self.establish_connection(host, port, use_tls).await?;

        // Send HEAD request
        let res = self
            .send_request(io, Method::HEAD, source.as_str(), host, Empty::<Bytes>::new())
            .await?;

        // Extract Content-Length header
        let file_size = res
            .headers()
            .get(hyper::header::CONTENT_LENGTH)
            .map(|v| -> Result<usize> {
                let size_str = v
                    .to_str()
                    .context("Invalid Content-Length header encoding")?;
                let size = size_str
                    .parse::<usize>()
                    .context("Failed to parse Content-Length as usize")?;
                Ok(size)
            });

        match file_size {
            None => {
                info!("No Content-Length header present");
                Ok(None)
            }
            Some(Ok(size)) => {
                info!("Content length: {} bytes ({:.2} MB)", size, size as f64 / 1_048_576.0);
                Ok(Some(size))
            }
            Some(Err(e)) => {
                error!("Failed to parse Content-Length,originated from tor client: {}", e);
                Err(CliantError::ParseError(format!(
                    "Content-Length parse error, originated from tor client: {e}"
                )))
            }
        }
    }


}


#[cfg(test)]
mod tests {
    use super::*;

    /// Initialize tracing for tests
    fn init_tracing() {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_test_writer()
            .try_init();
    }

    #[tokio::test]
    async fn test_tor_data_transport_http() -> Result<()> {
        init_tracing();
        
        let tor = TorAdapter::with_timeout(Duration::from_secs(270)).await?;
        let source = Url::parse("http://speedtest.tele2.net/1MB.zip")?;

        // Get file size
        let size = tor.total_bytes(source.clone()).await?;
        println!("Size of download is {} bytes", size.unwrap_or(0));

        // Note: 1MB.zip is 1,048,576 bytes (1024 * 1024), not 1024 bytes
        assert_eq!(Some(1_048_576), size);

        // Stream the data
        let mut data_stream = tor.receive_data(source).await?;
        let mut total_received = 0;

        while let Some(chunk) = data_stream.next().await {
            match chunk {
                Ok(value) => {
                    total_received += value.len();
                    if total_received % 100_000 < value.len() {
                        println!("Received {total_received} bytes so far...");
                    }
                }
                Err(err) => {
                    eprintln!("Error while receiving chunk: {err}");
                    return Err(err.into());
                }
            }
        }

        println!("Total received: {total_received} bytes");
        assert_eq!(size.unwrap(), total_received);

        Ok(())
    }

    #[tokio::test]
    async fn test_https_connection() -> Result<()> {
        init_tracing();

        let tor = TorAdapter::with_timeout(Duration::from_secs(60)).await?;
        
        // Test with HTTPS URL
        let source = Url::parse("https://www.example.com/")?;

        let mut data_stream = tor.receive_data(source).await?;
        let mut received_any = false;

        // Just verify we can receive some data over HTTPS
        let chunk = data_stream.next().await; 
        match chunk{
            Some(Ok(value)) =>{
                
                received_any = true;
                println!("Received {} bytes over HTTPS", value.len());
            
                
            }
            None=>eprintln!("No data recieved over HTTPS"),
            Some(Err(err))=>{
                eprintln!("HTTPS Error: {err}");        
            }
        }
        

        assert!(received_any, "Should have received some data over HTTPS");
        Ok(())
    }


    #[tokio::test]
    async fn test_head_request() -> Result<()> {
        init_tracing();

        let tor = TorAdapter::with_timeout(Duration::from_secs(60)).await?;
        let source = Url::parse("http://speedtest.tele2.net/1MB.zip")?;

        let size = tor.total_bytes(source).await?;
        
        assert!(size.is_some(), "Should have Content-Length header");
        assert_eq!(Some(1_048_576), size);

        Ok(())
    }
}
