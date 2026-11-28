//! Add servers to the local cache, so the desktop app starts with them.
//!
//! `PERRY_DATA_DIR=/tmp/perry cargo run -p perry-desktop --example seed_servers -- NAME=URL ...`
//!
//! It writes no tokens. Sign in from the app.

use perry_client_core::{Cache, SqliteCache};

fn main() -> anyhow::Result<()> {
    let dir = std::env::var_os("PERRY_DATA_DIR")
        .ok_or_else(|| anyhow::anyhow!("set PERRY_DATA_DIR to the data directory of the app"))?;
    std::fs::create_dir_all(&dir)?;
    let cache = SqliteCache::open(std::path::Path::new(&dir).join("client.db"))?;
    for arg in std::env::args().skip(1) {
        let (name, url) = arg
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("use NAME=URL, got {arg}"))?;
        let server = cache.add_server(name, url.trim_end_matches('/'))?;
        println!("added server {} ({})", server.id, name);
    }
    Ok(())
}
