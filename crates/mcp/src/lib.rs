//! Model Context Protocol (MCP) Server for Autonomous AI Video/Audio Editing (#102).
//!
//! Provides a standardized JSON-RPC 2.0 Model Context Protocol (Anthropic MCP) server
//! enabling LLMs (Claude, Gemini, ChatGPT) to autonomously compose, edit, grade,
//! and visually inspect complete video productions through standardized tool calls.

mod args;
mod assets;
pub mod preview;
mod provider;
pub mod scene3d;
pub mod session;
pub mod tools;

pub use provider::{text_content, ToolProvider};

use serde_json::{json, Value};
use session::McpSession;
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};
use tools::{execute_tool, get_tools};

pub const PROTOCOL_VERSION: &str = "2024-11-05";

/// The reply to a line that cannot be read as JSON.
fn parse_error(reason: &dyn std::fmt::Display) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": Value::Null,
        "error": { "code": -32700, "message": format!("Parse error: {reason}") }
    })
    .to_string()
}

/// Core MCP Server state and request dispatcher.
///
/// [`McpServer::run_stdio`] answers a line longer than 9 MiB with an invalid request error,
/// without holding it.
pub struct McpServer<P = Arc<Mutex<McpSession>>> {
    /// What provides the tools: the editing session, unless the server was made
    /// [with another provider](McpServer::with_provider).
    pub session: P,
    pub initialized: bool,
}

impl Default for McpServer {
    fn default() -> Self {
        Self::new()
    }
}

impl McpServer {
    pub fn new() -> Self {
        Self {
            session: Arc::new(Mutex::new(McpSession::new())),
            initialized: false,
        }
    }

    pub fn with_session(session: Arc<Mutex<McpSession>>) -> Self {
        Self::with_provider(session)
    }
}

impl<P: ToolProvider> McpServer<P> {
    /// A server for the tools of `provider`.
    pub fn with_provider(provider: P) -> Self {
        Self {
            session: provider,
            initialized: false,
        }
    }

    /// Process a single incoming JSON-RPC 2.0 message and return response JSON string.
    pub fn handle_message(&mut self, line: &str) -> Option<String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }

        let parsed: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => return Some(parse_error(&e)),
        };

        let id = parsed.get("id").cloned();
        let method = parsed.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = parsed.get("params").cloned().unwrap_or(json!({}));

        // A notification, which has a method and no id, is never answered, not even to say
        // that it was not understood.
        let is_notification = id.is_none() && parsed.get("method").is_some_and(Value::is_string);

        let response = match method {
            "initialize" => {
                self.initialized = true;
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": { "listChanged": false },
                        "resources": { "subscribe": false, "listChanged": false }
                    },
                    "serverInfo": {
                        "name": self.session.server_name(),
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": self.session.instructions()
                })
            }
            "notifications/initialized" | "initialized" => {
                return None;
            }
            "ping" => {
                json!({})
            }
            "tools/list" => {
                let tool_list: Vec<Value> = self
                    .session
                    .tools()
                    .into_iter()
                    .map(|t| {
                        json!({
                            "name": t.name,
                            "description": t.description,
                            "inputSchema": t.input_schema
                        })
                    })
                    .collect();
                json!({ "tools": tool_list })
            }
            "tools/call" => {
                let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or(json!({}));

                match self.session.call_tool(tool_name, arguments) {
                    Ok(result) => {
                        let content = self.session.content(tool_name, result);
                        json!({ "content": content, "isError": false })
                    }
                    Err(err) => {
                        json!({
                            "content": [{ "type": "text", "text": format!("Error: {err}") }],
                            "isError": true
                        })
                    }
                }
            }
            "resources/list" => {
                json!({ "resources": self.session.resources() })
            }
            "resources/read" => {
                let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("");
                match self.session.read_resource(uri) {
                    Some(text) => {
                        json!({ "contents": [{ "uri": uri, "mimeType": "application/json", "text": text }] })
                    }
                    None => {
                        let err_resp = json!({
                            "jsonrpc": "2.0",
                            "id": id.unwrap_or(Value::Null),
                            "error": { "code": -32602, "message": format!("Resource '{uri}' not found") }
                        });
                        return (!is_notification).then(|| err_resp.to_string());
                    }
                }
            }
            other => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": id.unwrap_or(Value::Null),
                    "error": { "code": -32601, "message": format!("Method '{other}' not found") }
                });
                return (!is_notification).then(|| err_resp.to_string());
            }
        };

        if is_notification {
            None
        } else {
            let resp = json!({
                "jsonrpc": "2.0",
                "id": id.unwrap_or(Value::Null),
                "result": response
            });
            Some(resp.to_string())
        }
    }

    /// Run stdio JSON-RPC loop reading from `reader` and writing to `writer`.
    ///
    /// A line that is not UTF-8 is answered with a parse error, like any other line that is not
    /// JSON, and the loop goes on.
    ///
    /// # Errors
    ///
    /// Only reading or writing ends the loop with an error.
    pub fn run_stdio<R: BufRead, W: Write>(
        &mut self,
        mut reader: R,
        mut writer: W,
    ) -> std::io::Result<()> {
        // The studio's limit on an HTTP request.
        const MAX_LINE_BYTES: usize = 9 << 20;
        let mut line = Vec::new();
        // One byte more than a line may have, to tell a line that is too long from one that is
        // not; its newline is that byte when it is exactly as long as it may be.
        let limit = MAX_LINE_BYTES as u64 + 1;
        while std::io::Read::take(&mut reader, limit).read_until(b'\n', &mut line)? > 0 {
            let response = if line.len() > MAX_LINE_BYTES && !line.ends_with(b"\n") {
                reader.skip_until(b'\n')?;
                Some(
                    json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {
                            "code": -32600,
                            "message": format!(
                                "Invalid Request: a message is at most {MAX_LINE_BYTES} bytes"
                            )
                        }
                    })
                    .to_string(),
                )
            } else {
                match std::str::from_utf8(&line) {
                    Ok(text) => self.handle_message(text),
                    Err(error) => Some(parse_error(&error)),
                }
            };
            if let Some(resp) = response {
                writeln!(writer, "{resp}")?;
                writer.flush()?;
            }
            line.clear();
        }
        Ok(())
    }
}

/// The video and audio editing server's own tools and resources.
impl ToolProvider for Arc<Mutex<McpSession>> {
    fn server_name(&self) -> &str {
        "Rust Motion & LightCraft MCP Server"
    }

    fn instructions(&self) -> &str {
        "Video/audio editing server: create projects, edit timeline tracks and clips, apply color grading, and add captions. Register media with asset_import before using it in clips. preview_frame decodes image and video assets but is not a final render, and render_composition is not implemented. For 3D, describe a scene with scene3d_create (nodes, relations such as place.on and place.next_to, camera framing), edit it with scene3d_apply and check the facts it returns; positions are resolved by the engine. scene3d_render draws the scene as an image so that you can look at it; it is a CPU preview, not a final render. 3D scenes are not placed on the timeline by this server yet."
    }

    fn tools(&self) -> Vec<tools::ToolDef> {
        get_tools()
    }

    fn call_tool(&self, name: &str, arguments: Value) -> Result<Value, String> {
        execute_tool(self, name, arguments)
    }

    fn content(&self, tool_name: &str, result: Value) -> Vec<Value> {
        if matches!(tool_name, "preview_frame" | "scene3d_render") {
            let data_url = result
                .get("image_data_url")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let mut report = result.clone();
            if let Some(report) = report.as_object_mut() {
                report.remove("image_data_url");
            }
            let heading = if tool_name == "scene3d_render" {
                "3D scene (CPU preview)".to_string()
            } else {
                let label = match result.get("preview_kind").and_then(Value::as_str) {
                    Some("media") => "Media",
                    Some("mixed") => "Mixed",
                    _ => "Schematic",
                };
                format!(
                    "{label} preview (not a final render) at frame {}",
                    result.get("frame_number").unwrap_or(&json!(0))
                )
            };
            let summary = format!(
                "{heading}\n{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
            vec![
                json!({ "type": "text", "text": summary }),
                json!({ "type": "image", "data": data_url.trim_start_matches("data:image/png;base64,"), "mimeType": "image/png" }),
            ]
        } else {
            vec![text_content(&result)]
        }
    }

    fn resources(&self) -> Vec<Value> {
        vec![
            json!({
                "uri": "motion://project",
                "name": "Active Project State",
                "mimeType": "application/json",
                "description": "Current composition dimensions, settings, and metadata"
            }),
            json!({
                "uri": "motion://timeline",
                "name": "NLE Timeline State",
                "mimeType": "application/json",
                "description": "Hierarchy of tracks, clips, and transitions"
            }),
        ]
    }

    fn read_resource(&self, uri: &str) -> Option<String> {
        let session = self
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match uri {
            "motion://project" => {
                Some(serde_json::to_string_pretty(&session.project).unwrap_or_default())
            }
            "motion://timeline" => {
                Some(serde_json::to_string_pretty(&session.timeline).unwrap_or_default())
            }
            _ => None,
        }
    }
}
