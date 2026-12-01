//! Headless Athena ADE orchestration daemon over HTTP, WebSocket RPC, and embedded MCP.

pub mod client;
pub mod protocol;
pub mod server;

pub use client::DaemonClient;
pub use protocol::{
    DaemonCapabilities, DaemonEvent, DaemonRequest, DaemonRpcResponse, DaemonSnapshot,
    HealthResponse,
};
pub use server::{AthenaDaemon, DaemonConfig, DaemonServerHandle};
