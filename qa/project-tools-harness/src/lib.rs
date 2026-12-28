// Created by Nikolas Kato on 27.12.2026
//! Tests what chats may ask about a project against real files and real Git repositories:
//! `cargo test --locked --manifest-path qa/project-tools-harness/Cargo.toml remote_mcp_relay`
// Only the calls that Windows needs to end a command with everything it started.
#![deny(unsafe_code)]
#![allow(dead_code)]

#[path = "../../../src-tauri/src/mesh_rc67_presence_qa.rs"]
mod mesh_rc67_presence_qa;
#[path = "../../../src-tauri/src/mesh_rc69_readonly_qa.rs"]
mod mesh_rc69_readonly_qa;
#[path = "../../../src-tauri/src/mesh_rc72_signed_server_qa.rs"]
mod mesh_rc72_signed_server_qa;
#[path = "registry.rs"]
mod project_registry;
#[path = "relay.rs"]
mod remote_mcp_relay;
