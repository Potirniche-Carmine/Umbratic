//! The Umbratic engine: it keeps the folders, workstreams and chats, runs the teams' agents through the Claude
//! Code, Codex, Antigravity and Grok Build CLIs, and talks to the interface over one sealed WebSocket on this
//! computer.

pub mod auto;
pub mod engine;
pub mod handoff;
pub mod link;
pub mod logging;
pub mod mcp;
pub mod model;
pub mod providers;
pub mod server;
pub mod store;
pub mod team;
pub mod worktrees;
