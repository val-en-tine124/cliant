use clap::{Parser, command};
use crate::features::save_to_local::cli::LocalArgs;

#[derive(Clone, Debug, Parser)]
pub struct GcpArgs {
    /// Name of the GCS bucket.
    #[arg(long)]
    pub gcp_bucket: String,

    /// Path to the GCS credentials file.
    #[arg(long)]
    pub gcp_credentials: Option<String>,

    #[command(flatten)]
    pub local_args: LocalArgs,
}

impl From<GcpArgs> for LocalArgs {
    fn from(gcp_args: GcpArgs) -> Self {
        gcp_args.local_args
    }
}
