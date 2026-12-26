//! What an MCP server serves, apart from the protocol.

use crate::tools::ToolDef;
use serde_json::{json, Value};

/// The tools and resources behind an [`McpServer`](crate::McpServer), which speaks the protocol
/// for them.
pub trait ToolProvider {
    /// `serverInfo.name` in the reply to `initialize`.
    fn server_name(&self) -> &str;

    /// `instructions` in the reply to `initialize`: what an agent should know about the tools.
    fn instructions(&self) -> &str;

    /// The tools `tools/list` names.
    fn tools(&self) -> Vec<ToolDef>;

    /// Run a tool.
    ///
    /// # Errors
    ///
    /// There is no such tool, or it refuses the arguments or fails. The agent gets the message
    /// as a failed call.
    fn call_tool(&self, name: &str, arguments: Value) -> Result<Value, String>;

    /// The content parts that report a successful call: by default the result as JSON text.
    fn content(&self, _name: &str, result: Value) -> Vec<Value> {
        vec![text_content(&result)]
    }

    /// The resources `resources/list` names.
    fn resources(&self) -> Vec<Value> {
        Vec::new()
    }

    /// The JSON text of the resource at `uri`, or `None` if there is none.
    fn read_resource(&self, _uri: &str) -> Option<String> {
        None
    }
}

/// A result as a text content part.
pub fn text_content(result: &Value) -> Value {
    json!({ "type": "text", "text": serde_json::to_string_pretty(result).unwrap_or_default() })
}
