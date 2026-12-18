use alloc::vec::Vec;
use strata_ui::ResolvedUiNode;

use crate::critic::DiagnosticFinding;

pub fn check_resolved_ui(_nodes: &[ResolvedUiNode], _viewport: [u32; 2]) -> Vec<DiagnosticFinding> {
    Vec::new()
}
