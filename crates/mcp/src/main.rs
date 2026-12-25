//! `rust-motion-mcp`: the MCP server over standard input and output.

use rust_motion_mcp::McpServer;

fn main() -> std::io::Result<()> {
    McpServer::new().run_stdio(std::io::stdin().lock(), std::io::stdout().lock())
}
