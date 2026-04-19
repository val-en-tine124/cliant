use std::time::Duration;
use async_trait::async_trait;
use tokio::sync::mpsc::channel;
use tokio_stream::{Stream, wrappers::ReceiverStream};
use anyhow::{Context, Result};
use reqwest_tracing::TracingMiddleware;
use secrecy::{ExposeSecret, SecretString};
use tracing::{debug, info, trace, warn};
use tracing::{error, instrument};
use bytes::Bytes;
use reqwest::{Client, header::CONTENT_LENGTH};
use reqwest_middleware::{ClientBuilder, ClientWithMiddleware};
use reqwest_retry::{RetryTransientMiddleware, policies::ExponentialBackoff};



use super::config::HttpArgs;
use crate::shared::network::BoxedStream;
use crate::shared::{errors::CliantError, network::DataTransport};


pub struct HttpAdapter {
    client: ClientWithMiddleware,
    username:Option<String>,
    password:Option<SecretString>,
}

impl HttpAdapter {
    #[allow(clippy::cast_possible_truncation)]
    #[instrument(name="new_http_adapter",fields(config=format!("{:?}\n", http_args,)))]
    pub fn new(http_args: HttpArgs) -> Result<Self> {
        let retry_args = http_args.retry_args;
        let delay_secs = *retry_args.retry_delay_secs();
        let max_retry_bound = delay_secs.max(10); // clamp delay sec to 10 secs.
        let retry_policy = ExponentialBackoff::builder()
            .retry_bounds(
                Duration::from_secs(1),
                Duration::from_secs(max_retry_bound as u64),
            )
            
            .build_with_max_retries(*retry_args.max_no_retries() as u32);
        let retry_middleware =
            RetryTransientMiddleware::new_with_policy(retry_policy); // Enable retry with exponential backoff.
        let try_client = Client::try_from(http_args.clone())
            .context("Can't create http client due to misconfiguration.")?;
        let client: ClientWithMiddleware = ClientBuilder::new(try_client)
            .with(TracingMiddleware::default()) // Enable built-in http client tracing and logging.
            .with(retry_middleware)
            .build();

        Ok(Self { client,username:http_args.username,password:http_args.password })
    }
}
#[async_trait]
impl DataTransport for HttpAdapter {
    #[instrument(name="recieve_data",skip(self),fields(source))]
    async fn receive_data(
        &self,
        source: url::Url,
    ) -> Result<
        BoxedStream,
        CliantError,
    >
    {
        debug!("Initializing channels for streaming data from source {}...",source.clone());
        let (tx, rx) = channel(256);
        debug!("Initialization completed.");
        let mut client=self.client.get(source.clone());
        if self.username.is_some(){
            let password=self.password.clone().map(|p|p.expose_secret().to_string());
            let username=self.username.clone().unwrap();
            client=client.basic_auth(username,password);
        }
        match client.send().await {
            Ok(mut resp) => {
                loop {
                    match resp.chunk().await {
                        Ok(Some(bytes)) => {
                            trace!("Recieved chunk of len {} from source {}",bytes.len(),source.clone());
                            if let Err(err) = tx.send(Ok(bytes)).await {
                                error!(error = %err, "Error sending bytes to channel");
                                return Err(CliantError::Fatal(
                                    "Error sending bytes to channel".into(),
                                ));
                            }
                        }
                        Ok(None) => {
                            info!("Streaming of chunks from {} completed.",source.clone());
                            break;
                        }
                        Err(err) => {
                            //Propagate error to sender to handle it.
                            error!(error = %err, "Error sending error to channel");
                            return Err(CliantError::ReqwestClient(err));
                        }
                    }
                }
            }
            Err(err) => {
                error!(error = %err,"could'nt download {source}.");
                return Err(CliantError::ReqwestMiddleware(err));
            }
        }
        Ok(Box::pin(ReceiverStream::new(rx)))
    }

    #[instrument(name="total_bytes",skip(self),fields(source))]
    async fn total_bytes(&self,source:url::Url)->Result<Option<usize>,CliantError> {
        debug!("getting total size of {}",source.clone());
        
        let resp=self.client.head(source.clone()).send().await?;
        debug!("Sent HTTP head request to {}",source.clone());
        let size_result = resp
            .headers()
            .get(CONTENT_LENGTH)
            .map(|header| -> Result<&str> {
                let header_str = header.to_str().context(
                    "Error !, Can't convert response header CONTENT-LENGTH header to string",
                )?;
                Ok(header_str)
            });
        

        let size_info=if let Some(size) = size_result {
            
            
            Some(size?.trim().parse::<usize>().map_err(
                |err| CliantError::ParseError(format!("Error !, Can't convert  file size from http header to usize object header,caused by:{err}")),
            )?)
            
        } else {
            warn!(
                "Can't get download size for url {} ,in http header Content-Length", &source
            );
            None
        };
        if size_info.is_none(){
            warn!("Download size is unknown for url {}.",source.clone());
        }else{
        debug!("Got download size {} bytes.",size_info.unwrap());
    }
    Ok(size_info)
}
}


#[tokio::test]
async fn test_download() -> Result<()> {
    use url::Url;
    use tokio_stream::StreamExt;
    
    let adapter = HttpAdapter::new(HttpArgs::default())?;
    let source = Url::parse("http://speedtest.tele2.net/1MB.zip")?;
    let stream_result = adapter.receive_data(source).await;
    match stream_result {
        Ok(mut stream) => {
            let next_stream: std::result::Result<Option<Bytes>, CliantError>=stream.try_next().await;
            assert!(next_stream.is_ok());
            assert!(next_stream.is_ok_and(|e|e.is_some())); // safe to call unwrap here it won't panic.
        }

        Err(err) => {
            println!("something happened :{err}");
        }
    }
    Ok(())
}
