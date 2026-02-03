
use super::config::HttpArgs;
pub struct TorAdapter;

impl TorAdapter{
    #[instrument(name="new_tor_http_adapter",fields(config=format!("{:?}\n", http_args,)))]
    pub fn new(http_args: HttpArgs) -> Result<Self> {
        
        Ok(Self)
    }
}

impl DataTransport for TorAdapter {
    async fn receive_data(&self,source:Url) -> Result<impl Stream<Item = Result<Bytes,CliantError>>+Unpin,CliantError>;
    async fn total_bytes(&self,source:Url)->Result<Option<usize>,CliantError> ;


}