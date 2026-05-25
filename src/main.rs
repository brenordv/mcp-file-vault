use vault_mcp::{adapter, config};

#[tokio::main]
async fn main() {
    config::init_tracing();

    if let Err(err) = adapter::run().await {
        tracing::error!(error = ?err, "fatal error");
        eprintln!("vault-mcp: fatal error: {err:#}");
        std::process::exit(1);
    }
}
