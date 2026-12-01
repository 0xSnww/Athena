//! Headless Athena ADE orchestration daemon over HTTP, WebSocket RPC, and embedded MCP.

pub mod client;
pub mod preview_tunnel;
pub mod protocol;
pub mod server;

pub use client::DaemonClient;
pub use preview_tunnel::{
    build_preview_proxy_url, proxy_loopback_preview, validate_loopback_preview_url,
};
pub use protocol::{
    DaemonCapabilities, DaemonEvent, DaemonRequest, DaemonRpcResponse, DaemonSnapshot,
    HealthResponse,
};
pub use server::{AthenaDaemon, DaemonConfig, DaemonServerHandle};
