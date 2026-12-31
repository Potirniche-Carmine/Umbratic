//! The Umbratic engine: it keeps the channels, DMs and chats, runs the agents through the Claude
//! Code, Codex, Antigravity, Grok Build and OpenCode CLIs, and talks to the interface over one sealed WebSocket on this
//! computer.

pub mod apps;
pub mod artifacts;
pub mod ask;
pub mod automations;
pub mod browser;
pub mod computer;
pub mod dictation;
pub mod documents;
pub mod engine;
pub mod feedback;
pub mod finder;
pub mod gguf;
pub mod handoff;
pub mod images;
pub mod link;
pub mod local;
pub mod logging;
pub mod mcp;
pub mod model;
pub mod previews;
pub mod providers;
pub mod remote;
pub mod sandbox;
pub mod seating;
pub mod server;
pub mod shell;
pub mod skills;
pub mod store;
pub mod team;
pub mod videos;
pub mod worktrees;
