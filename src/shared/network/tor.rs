
use crate::shared::{errors::CliantError, network::DataTransport};

use super::config::HttpArgs;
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

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const CHANNEL_BUFFER_SIZE: usize = 256;

///This trait has no method and is meant to prevent compiler error msg two none auto traits in trait object
trait TorAsyncReadWrite:AsyncRead + AsyncWrite + Unpin + Send{

}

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
                CliantError::TorClient(format!("Tor bootstrap failed: {e}"))
            })?;

        debug!("Tor client bootstrapped successfully");  
        Ok(tor_client)
    }

    /// Create a new TorAdapter with custom timeout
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
                CliantError::TorClient(format!("Connection timeout to {}:{}", host, port))
            })?
            .map_err(|e| {
                error!("Failed to connect through Tor to {}:{}: {}", host, port, e);
                CliantError::TorClient(format!("Tor connection failed: {e}"))
            })?;

        debug!("Tor circuit established to {}:{}", host, port);

        if use_tls {
            // ── 3. TLS handshake over Tor stream ──────────────────────────────
            info!("Performing TLS handshake with {}", host);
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
        info!("Establishing HTTP/1.1 connection");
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
                Ok(_) => debug!("HTTP connection closed cleanly"),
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

impl DataTransport for TorAdapter {
    async fn receive_data(&self,source:Url) -> Result<impl Stream<Item = Result<Bytes,CliantError>>+Unpin,CliantError>{

        let host = source.domain().context(format!("Url '{}' has no url domain component.",source.clone()))?;
        let port = if source.scheme() == "https"{443u16}else{80}; // HTTPS; this incomplete add extra code for raw HTTPS handling.

        // ── 2. Open an anonymous Tor circuit to the target ────────────────────
        let data_stream = self.tor_client.connect((host, port)).await.map_err(|e| CliantError::TorClient(e.to_string()))?;

        // ── 3. TLS handshake over the Tor stream (rustls) ─────────────────────
        let connector = TlsConnector::from(Self::tls_config());

        // ServerName is used for both SNI and post-handshake certificate verification.
        let server_name = ServerName::try_from(host).map_err(|e| CliantError::TorClient(e.to_string()))?.to_owned();
        let tls_stream = connector.connect(server_name, data_stream).await?;

        // ── 4. Wrap for hyper and do the HTTP/1.1 handshake ───────────────────
        let io = TokioIo::new(tls_stream);
        let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.map_err(|e| CliantError::TorClient(e.to_string()))?;

        // hyper requires the connection to be driven in the background.
        tokio::task::spawn(async move {
            if let Err(e) = conn.await {
                error!("hyper connection error: {e}");
            }
        });

        // ── 5. Send the GET request ───────────────────────────────────────────
        let req = Request::builder()
            .uri(source.to_string())
            .header(hyper::header::HOST, host)
            .body(Empty::<Bytes>::new()).map_err(|e| CliantError::TorClient(e.to_string()))?;

        let res = sender.send_request(req).await.map_err(|e| CliantError::TorClient(e.to_string()))?;
        debug!("Status : {}", res.status());
        debug!("Headers: {:?}", res.headers());

        // ── 6. Stream the response body — nothing buffered in full ───────────
        let mut body = res.into_body();
        

        let (tx,rx) = channel(256); // I use 256 limit for backpressure.

        while let Some(frame_result) = body.frame().await {
            let frame = frame_result.map_err(|e| CliantError::TorClient(e.to_string()))?;

            // Data frames carry the actual payload bytes.
            // Trailer frames (if any) have no data_ref() — skip or inspect as needed.
            if let Some(data) = frame.data_ref() {
                tx.send(Ok(data.clone())).await.map_err(|e| CliantError::TorClient(e.to_string()))?;
            }
        }

        Ok(ReceiverStream::new(rx))
    }
    async fn total_bytes(&self,source:Url)->Result<Option<usize>,CliantError>{
        

        let host = source.domain().context(format!("Url '{}' has no url domain component.",source.clone()))?;
        let port = if source.scheme() == "https"{443u16}else{80}; // HTTPS

        // ── 2. Open an anonymous Tor circuit to the target ────────────────────
        let data_stream = self.tor_client.connect((host, port)).await.map_err(|e| CliantError::TorClient(e.to_string()))?;

        // ── 3. TLS handshake over the Tor stream (rustls) ─────────────────────
        let connector = TlsConnector::from(Self::tls_config());
        
        // ServerName is used for both SNI and post-handshake certificate verification.
        let server_name = ServerName::try_from(host).map_err(|e| CliantError::TorClient(e.to_string()))?.to_owned();
        let tls_stream = connector.connect(server_name, data_stream).await?;

        // ── 4. Wrap for hyper and do the HTTP/1.1 handshake ───────────────────
        let io = TokioIo::new(tls_stream);
        let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.map_err(|e| CliantError::TorClient(e.to_string()))?;

        // hyper requires the connection to be driven in the background.
        tokio::task::spawn(async move {
            if let Err(e) = conn.await {
                error!("hyper connection error: {e}");
            }
        });

        // ── 5. Send the GET request ───────────────────────────────────────────
        let req = Request::builder()
            .uri(source.to_string())
            .method(Method::HEAD)
            .header(hyper::header::HOST, host)
            .body(Empty::<Bytes>::new()).map_err(|e| CliantError::TorClient(e.to_string()))?;

        let res = sender.send_request(req).await.map_err(|e| CliantError::TorClient(e.to_string()))?;
        debug!("Status : {}", res.status());
        debug!("Headers: {:?}", res.headers());

        // ── 6. Stream the response body — nothing buffered in full ───────────
        let file_size = res.headers().get(hyper::header::CONTENT_LENGTH).map(|v| -> Result<usize> {Ok(v.to_str()?.parse::<usize>()?)});
        match file_size{
            None => Ok(None),
            Some(Ok(size))=> {Ok(Some(size))},
            Some(Err(e)) => {Err(CliantError::TorClient(e.to_string()))}
        }
        
    }


}

#[tokio::test]
async fn test_tor_data_transport()->Result<()>{
    let tor=TorAdapter::new().await?;
    let source = Url::parse("http://speedtest.tele2.net/1MB.zip")?;
    let size = tor.total_bytes(source.clone()).await?;
    println!("Size of download is {}",size.unwrap_or(0));
    assert_eq!(Some(1024),size);
    let mut data_stream=tor.receive_data(source).await?;
    while let Some(chunk) = data_stream.next().await{
        match chunk{
            Ok(value) => println!("{value:?}"),
            Err(err)=> println!("Err while recieving chunk {err}"),
        }
    }

    Ok(())
}