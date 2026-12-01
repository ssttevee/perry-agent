//! Start fixture servers for a manual run of the desktop app.
//!
//! `cargo run -p perry-fixture -- 7701 7702` starts two servers on 127.0.0.1. With no argument
//! it starts two servers on random ports. Add the printed URLs in the app and sign in. The
//! sign-in needs no password. Set `PERRY_FIXTURE_ADMIN=1` to make the user an instance admin.

use perry_fixture::FixtureServer;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_target(false).init();
    let ports: Vec<u16> = std::env::args()
        .skip(1)
        .filter_map(|a| a.parse().ok())
        .collect();
    let names = ["Fixture A", "Fixture B"];
    let mut servers = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let port = ports.get(i).copied().unwrap_or(0);
        let server = FixtureServer::start(name, port).await;
        server.set_auto_connect(true);
        server.set_admin(std::env::var_os("PERRY_FIXTURE_ADMIN").is_some());
        println!("{name}: {}", server.url());
        servers.push(server);
    }
    println!("Send a prompt that contains `tool` or `ask` to see a tool call or a UI request.");
    let _ = tokio::signal::ctrl_c().await;
}
