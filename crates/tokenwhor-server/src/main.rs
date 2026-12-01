#[tokio::main]
async fn main() {
    if let Err(error) = tokenwhor_server::serve_from_env().await {
        eprintln!("tokenwhor-server: {error}");
        std::process::exit(1);
    }
}
