//! What loom does, without a UI: loomd runs it, and the window (and any later face) draws
//! it. Nothing here knows about widgets or a main loop: work runs
//! on its own threads and reports over channels.

// The settings file is one json! of every setting, deeper than the default allows.
#![recursion_limit = "256"]

pub mod agent;
pub mod api;
pub mod asks;
pub mod audit;
pub mod aware;
pub mod bridges;
pub mod board;
pub mod browser;
pub mod capture;
pub mod changes;
pub mod claude_md;
pub mod code_search;
pub mod command_widgets;
pub mod compacted;
pub mod file_icons;
pub mod files;
pub mod control;
pub mod decisions;
pub mod digest;
pub mod embed;
pub mod history;
pub mod hub;
pub mod jobs;
pub mod jobs_api;
pub mod library;
pub mod lists;
pub mod journal;
pub mod lanes;
pub mod log;
pub mod mcp;
pub mod memory;
pub mod notes;
pub mod notes_api;
pub mod notes_chat;
pub mod paths;
pub mod plugin;
pub mod project_files;
pub mod project_icon;
pub mod provider;
pub mod quickopen;
pub mod recipes;
pub mod repos;
pub mod rt;
pub mod schedule;
pub mod sandbox;
pub mod scope;
pub mod scribe;
pub mod settings;
pub mod state;
pub mod asr;
pub mod stt;
pub mod todo;
pub mod trust;
pub mod unattended;
pub mod usage_history;
pub mod topics;
pub mod vault;
pub mod window;
pub mod workflow;
pub mod workspace;
pub mod worktrees;

#[cfg(test)]
mod fuzz;
