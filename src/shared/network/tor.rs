
use crate::shared::{errors::CliantError, network::DataTransport};

use super::config::HttpArgs;
use bytes::Bytes;
use tokio_stream::{Stream, StreamExt, wrappers::ReceiverStream};
use tokio::sync::mpsc::channel;
use anyhow::{Result,Context};
use tracing::{instrument,debug,error};
use url::Url;
use std::sync::Arc;

use arti_client::{config::TorClientConfig, TorClient};
use http_body_util::{BodyExt, Empty};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use tor_rtcompat::PreferredRuntime;
use rustls::ClientConfig;
use rustls_pki_types::ServerName;
use tokio::io::AsyncWriteExt;
use tokio_rustls::TlsConnector;

pub struct TorAdapter{
    tor_client:TorClient<PreferredRuntime>,
}

impl TorAdapter{
    #[instrument(name="new_tor_http_adapter",)]
    pub async fn new() -> Result<Self,CliantError> {
            // ── 1. Bootstrap a Tor client ─────────────────────────────────────────
        let tor_config = TorClientConfig::default();
        let tor_client: TorClient<PreferredRuntime> = TorClient::create_bootstrapped(tor_config).await.map_err(|e| CliantError::TorClient(e.to_string()))?;  
        Ok(Self{
            tor_client
        })
    }

    /// Build a rustls `ClientConfig` that trusts the standard Web PKI root CAs
    /// (via the `webpki-roots` crate — no system-store dependency).
    fn tls_config() -> Arc<ClientConfig> {
        let mut roots = rustls::RootCertStore::empty();
        // webpki_roots::TLS_SERVER_ROOTS is a static slice of the Mozilla root program certs.
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

        Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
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
            Err(err)=> println!("Err while recieving chunk {}",err),
        }
    }

    Ok(())
}