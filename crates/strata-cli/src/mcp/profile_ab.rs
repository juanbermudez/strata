//! Paired ABBA profiling MCP handler stub.

use serde_json::Value;

use super::{session::fail, Session, ToolResult};

pub fn profile_ab(_s: &mut Session, _a: &Value) -> ToolResult {
    Err(fail("not_ready", None, "stub"))
}
