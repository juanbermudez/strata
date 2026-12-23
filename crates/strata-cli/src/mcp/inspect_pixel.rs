//! CPU ray pixel inspection MCP handler stub.

use serde_json::Value;

use super::{session::fail, Session, ToolResult};

pub fn render_inspect_pixel(_s: &mut Session, _a: &Value) -> ToolResult {
    Err(fail("not_ready", None, "stub"))
}
