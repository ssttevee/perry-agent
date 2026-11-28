//! Runner health checks.

use std::time::Duration;

use async_trait::async_trait;
use tokio::net::TcpStream;

/// Check if a runner accepts connections.
///
/// The first implementation is a TCP connect ([`TcpHealth`]). WI-012 can add a check
/// that waits for the runner WebSocket hello.
#[async_trait]
pub trait RunnerHealth: Send + Sync {
    /// Return `Ok` when the runner at `host:port` is ready. One attempt, no retry.
    async fn check(&self, host: &str, port: u16) -> Result<(), String>;
}

/// A TCP connect with a timeout.
#[derive(Debug, Clone)]
pub struct TcpHealth {
    pub timeout: Duration,
}

impl Default for TcpHealth {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(2),
        }
    }
}

#[async_trait]
impl RunnerHealth for TcpHealth {
    async fn check(&self, host: &str, port: u16) -> Result<(), String> {
        match tokio::time::timeout(self.timeout, TcpStream::connect((host, port))).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("connect timed out".to_owned()),
        }
    }
}
