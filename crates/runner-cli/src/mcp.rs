//! Relay MCP requests from the agent's standard streams to the runner.

use runner_core::{Error, McpServer, StdioMcp};
use tokio::io::{BufReader, stdin, stdout};

/// Serve the private runner MCP proxy over standard input and output.
pub async fn serve_mcp() -> Result<(), Error> {
    let server = StdioMcp::from_env()?;
    let server: &dyn McpServer = &server;
    Ok(server
        .serve(&mut BufReader::new(stdin()), &mut stdout())
        .await?)
}
