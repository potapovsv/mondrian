use clap::Parser;
use mondrian::ConnectionConfig;
use mondrian_xmla::{RolapEngine, XmlaHttpConfig, serve};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;

#[derive(Debug, Parser)]
#[command(
    name = "mondrian-xmla",
    version,
    about = "Serve Mondrian XML/A over HTTP"
)]
struct Args {
    #[arg(long, help = "MySQL/PostgreSQL connection URL")]
    database_url: String,
    #[arg(long, help = "Path to Mondrian schema XML")]
    catalog: PathBuf,
    #[arg(long, default_value = "127.0.0.1:8080", help = "HTTP listen address")]
    listen: SocketAddr,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let engine =
        RolapEngine::connect(ConnectionConfig::new(args.database_url, args.catalog)).await?;
    let listener = TcpListener::bind(args.listen).await?;
    eprintln!(
        "Mondrian XML/A listening on http://{}/xmla",
        listener.local_addr()?
    );
    serve(listener, Arc::new(engine), XmlaHttpConfig::default()).await?;
    Ok(())
}
