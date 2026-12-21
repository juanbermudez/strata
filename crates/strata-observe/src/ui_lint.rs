use alloc::{collections::BTreeSet, format, string::String, vec::Vec};
use strata_core::math::abs_f32;
use strata_ui::behavior::MIN_MODAL_LAYER_ID;
use strata_ui::hit::MIN_HIT_SLOP_PX;
use strata_ui::{ResolvedUiNode, UiRect, UiStateMask};

use crate::codes::DiagCode;
use crate::critic::DiagnosticFinding;

const OVERLAP_EPS: f32 = 1e-3;
const CONSTRAINT_EPS: f32 = 0.5;

fn finding(code: DiagCode, node_id: u32, path: String, message: String) -> DiagnosticFinding {
    DiagnosticFinding {
        code,
        severity: code.severity(),
        entity: Some(format!("ui_node:{node_id}")),
        path,
        message,
        fix_hint: None,
    }
}

fn rect_is_finite(r: UiRect) -> bool {
    r.x.is_finite()
        && r.y.is_finite()
        && r.w.is_finite()
        && r.h.is_finite()
        && r.right().is_finite()
        && r.bottom().is_finite()
}

fn rect_in_viewport(r: UiRect, vw: f32, vh: f32) -> bool {
    r.x >= -OVERLAP_EPS
        && r.y >= -OVERLAP_EPS
        && r.right() <= vw + OVERLAP_EPS
        && r.bottom() <= vh + OVERLAP_EPS
}

fn is_interactive(node: &ResolvedUiNode) -> bool {
    !node.state.contains(UiStateMask::DISABLED)
}

fn spans_overlap(a0: f32, a1: f32, b0: f32, b1: f32) -> bool {
    a0.max(b0) + OVERLAP_EPS < a1.min(b1)
}

fn rects_strictly_overlap(a: UiRect, b: UiRect) -> bool {
    a.w > 0.0
        && a.h > 0.0
        && b.w > 0.0
        && b.h > 0.0
        && spans_overlap(a.x, a.right(), b.x, b.right())
        && spans_overlap(a.y, a.bottom(), b.y, b.bottom())
}

fn axis_constrained_x(idx: usize, nodes: &[ResolvedUiNode], vw: f32) -> bool {
    let target = nodes[idx];
    let r = target.hit_rect;
    if r.x <= CONSTRAINT_EPS || r.right() >= vw - CONSTRAINT_EPS {
        return true;
    }
    for (j, other) in nodes.iter().enumerate() {
        if j == idx || other.layer != target.layer || !is_interactive(other) {
            continue;
        }
        let o = other.hit_rect;
        if !rect_is_finite(o) || o.w <= 0.0 || o.h <= 0.0 {
            continue;
        }
        if spans_overlap(r.y, r.bottom(), o.y, o.bottom())
            && (abs_f32(r.right() - o.x) <= CONSTRAINT_EPS
                || abs_f32(o.right() - r.x) <= CONSTRAINT_EPS)
        {
            return true;
        }
    }
    false
}

fn axis_constrained_y(idx: usize, nodes: &[ResolvedUiNode], vh: f32) -> bool {
    let target = nodes[idx];
    let r = target.hit_rect;
    if r.y <= CONSTRAINT_EPS || r.bottom() >= vh - CONSTRAINT_EPS {
        return true;
    }
    for (j, other) in nodes.iter().enumerate() {
        if j == idx || other.layer != target.layer || !is_interactive(other) {
            continue;
        }
        let o = other.hit_rect;
        if !rect_is_finite(o) || o.w <= 0.0 || o.h <= 0.0 {
            continue;
        }
        if spans_overlap(r.x, r.right(), o.x, o.right())
            && (abs_f32(r.bottom() - o.y) <= CONSTRAINT_EPS
                || abs_f32(o.bottom() - r.y) <= CONSTRAINT_EPS)
        {
            return true;
        }
    }
    false
}

/// Check a text run before shaping, retaining each feature's source position.
pub fn check_text_features(node_id: u32, features: &[&str]) -> Vec<DiagnosticFinding> {
    features
        .iter()
        .enumerate()
        .filter_map(|(index, &tag)| {
            let error = strata_ui::text::validate_ltr_features(&[tag]).err()?;
            Some(finding(
                DiagCode::UI_TEXT_FEATURE_NOT_WHITELISTED,
                node_id,
                format!("/ui/{node_id}/text/features/{index}"),
                error.detail,
            ))
        })
        .collect()
}

pub fn check_resolved_ui(nodes: &[ResolvedUiNode], viewport: [u32; 2]) -> Vec<DiagnosticFinding> {
    let mut out = Vec::new();
    let vw = viewport[0] as f32;
    let vh = viewport[1] as f32;

    let mut seen_ids: BTreeSet<u32> = BTreeSet::new();
    let mut escape_layers: BTreeSet<i32> = BTreeSet::new();
    for node in nodes {
        if node.has_close_escape {
            escape_layers.insert(node.layer);
        }
    }

    for (idx, node) in nodes.iter().enumerate() {
        let id = node.id.0;
        if !seen_ids.insert(id) {
            out.push(finding(
                DiagCode::UI_NODE_DUPLICATE,
                id,
                format!("/ui/{idx}/id"),
                format!("Duplicate resolved UI node id {id}."),
            ));
        }

        for (label, rect) in [("visual_rect", node.visual_rect), ("hit_rect", node.hit_rect)] {
            let path = format!("/ui/{idx}/{label}");
            if !rect_is_finite(rect) {
                out.push(finding(
                    DiagCode::FIELD_NONFINITE,
                    id,
                    path,
                    format!("UI node {id} {label} contains non-finite coordinates."),
                ));
                continue;
            }
            if rect.w <= 0.0 || rect.h <= 0.0 {
                out.push(finding(
                    DiagCode::UI_ZERO_AREA,
                    id,
                    path,
                    format!(
                        "UI node {id} {label} has non-positive dimensions ({:.1}x{:.1}).",
                        rect.w, rect.h
                    ),
                ));
                continue;
            }
            if !rect_in_viewport(rect, vw, vh) {
                out.push(finding(
                    DiagCode::UI_OFFSCREEN,
                    id,
                    path,
                    format!(
                        "UI node {id} {label} [{:.1}, {:.1}, {:.1}, {:.1}] exceeds viewport {}x{}.",
                        rect.x, rect.y, rect.w, rect.h, viewport[0], viewport[1]
                    ),
                ));
            }
        }

        if is_interactive(node)
            && rect_is_finite(node.hit_rect)
            && node.hit_rect.w > 0.0
            && node.hit_rect.h > 0.0
        {
            let under_w = node.hit_rect.w + OVERLAP_EPS < MIN_HIT_SLOP_PX
                && !axis_constrained_x(idx, nodes, vw);
            let under_h = node.hit_rect.h + OVERLAP_EPS < MIN_HIT_SLOP_PX
                && !axis_constrained_y(idx, nodes, vh);
            if under_w || under_h {
                out.push(finding(
                    DiagCode::FIELD_OUT_OF_RANGE,
                    id,
                    format!("/ui/{idx}/hit_rect"),
                    format!(
                        "Interactive UI node {id} hit_rect ({:.1}x{:.1}) is below unconstrained {:.0} px floor.",
                        node.hit_rect.w, node.hit_rect.h, MIN_HIT_SLOP_PX
                    ),
                ));
            }
        }

        if node.modal {
            if node.layer < MIN_MODAL_LAYER_ID {
                out.push(finding(
                    DiagCode::FIELD_OUT_OF_RANGE,
                    id,
                    format!("/ui/{idx}/layer"),
                    format!(
                        "Modal UI node {id} uses layer {}, below minimum modal layer {MIN_MODAL_LAYER_ID}.",
                        node.layer
                    ),
                ));
            }
            if !escape_layers.contains(&node.layer) {
                out.push(finding(
                    DiagCode::UI_MODAL_WITHOUT_EXIT,
                    id,
                    format!("/ui/{idx}/has_close_escape"),
                    format!(
                        "Modal UI node {id} on layer {} has no close/escape path.",
                        node.layer
                    ),
                ));
            }
        }
    }

    for i in 0..nodes.len() {
        let a = nodes[i];
        if !is_interactive(&a) || !rect_is_finite(a.hit_rect) {
            continue;
        }
        for (j, b) in nodes.iter().enumerate().skip(i + 1) {
            if a.layer != b.layer || !is_interactive(b) || !rect_is_finite(b.hit_rect) {
                continue;
            }
            if rects_strictly_overlap(a.hit_rect, b.hit_rect) {
                out.push(finding(
                    DiagCode::FIELD_OUT_OF_RANGE,
                    a.id.0,
                    format!("/ui/{i}/hit_rect"),
                    format!(
                        "Interactive UI nodes {} and {} have overlapping hit_rects on layer {} (indices {i} and {j}).",
                        a.id.0, b.id.0, a.layer
                    ),
                ));
            }
        }
    }

    out.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then(a.code.cmp(&b.code))
            .then(a.entity.cmp(&b.entity))
            .then(a.path.cmp(&b.path))
            .then(a.message.cmp(&b.message))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use strata_ui::hit::apply_resolved_hit_rects;
    use strata_ui::UiNodeId;

    #[test]
    fn text_run_reports_each_unsupported_feature_at_its_source_index() {
        let findings = check_text_features(7, &["liga", "kern", "calt"]);
        assert_eq!(findings.len(), 2);
        for (finding, index) in findings.iter().zip([0, 2]) {
            assert_eq!(finding.code, DiagCode::UI_TEXT_FEATURE_NOT_WHITELISTED);
            assert_eq!(finding.severity, finding.code.severity());
            assert_eq!(finding.entity.as_deref(), Some("ui_node:7"));
            assert_eq!(finding.path, format!("/ui/7/text/features/{index}"));
        }
        assert!(check_text_features(7, &["tnum", "lnum", "case", "zero"]).is_empty());
    }

    fn make_node(
        id: u32,
        visual: UiRect,
        hit: UiRect,
        layer: i32,
        modal: bool,
        has_close_escape: bool,
    ) -> ResolvedUiNode {
        ResolvedUiNode {
            id: UiNodeId(id),
            visual_rect: visual,
            hit_rect: hit,
            layer,
            modal,
            has_close_escape,
            state: UiStateMask::RESTING,
        }
    }

    #[test]
    fn clean_layout_and_midpoint_clamped_siblings_emit_zero_findings() {
        let mut nodes = [
            make_node(
                1,
                UiRect::new(100.0, 100.0, 16.0, 16.0),
                UiRect::new(100.0, 100.0, 16.0, 16.0),
                0,
                false,
                false,
            ),
            make_node(
                2,
                UiRect::new(124.0, 100.0, 16.0, 16.0),
                UiRect::new(124.0, 100.0, 16.0, 16.0),
                0,
                false,
                false,
            ),
            make_node(
                3,
                UiRect::new(400.0, 200.0, 320.0, 200.0),
                UiRect::new(400.0, 200.0, 320.0, 200.0),
                20,
                true,
                true,
            ),
        ];
        apply_resolved_hit_rects(&mut nodes[..2], MIN_HIT_SLOP_PX);
        let findings = check_resolved_ui(&nodes, [1280, 720]);
        assert!(findings.is_empty(), "expected clean layout, got {findings:?}");
    }

    #[test]
    fn flags_overlapping_hit_slop_offscreen_small_target_and_bad_modals() {
        let nodes = [
            make_node(
                1,
                UiRect::new(100.0, 100.0, 44.0, 44.0),
                UiRect::new(100.0, 100.0, 44.0, 44.0),
                0,
                false,
                false,
            ),
            make_node(
                2,
                UiRect::new(130.0, 100.0, 44.0, 44.0),
                UiRect::new(130.0, 100.0, 44.0, 44.0),
                0,
                false,
                false,
            ),
            make_node(
                3,
                UiRect::new(1260.0, 100.0, 40.0, 40.0),
                UiRect::new(1260.0, 100.0, 40.0, 40.0),
                0,
                false,
                false,
            ),
            make_node(
                4,
                UiRect::new(500.0, 500.0, 18.0, 18.0),
                UiRect::new(500.0, 500.0, 18.0, 18.0),
                0,
                false,
                false,
            ),
            make_node(
                5,
                UiRect::new(200.0, 200.0, 240.0, 160.0),
                UiRect::new(200.0, 200.0, 240.0, 160.0),
                10,
                true,
                false,
            ),
        ];
        let findings = check_resolved_ui(&nodes, [1280, 720]);
        assert!(findings.iter().any(|f| f.code == DiagCode::UI_OFFSCREEN));
        assert!(findings
            .iter()
            .any(|f| f.code == DiagCode::UI_MODAL_WITHOUT_EXIT));
        assert!(findings
            .iter()
            .any(|f| f.message.contains("overlapping hit_rects")));
        assert!(findings
            .iter()
            .any(|f| f.message.contains("below unconstrained")));
        assert!(findings
            .iter()
            .any(|f| f.message.contains("below minimum modal layer")));
    }

    #[test]
    fn flags_nonfinite_and_zero_area_rects() {
        let nodes = [
            make_node(
                10,
                UiRect::new(f32::NAN, 10.0, 40.0, 40.0),
                UiRect::new(10.0, 10.0, 40.0, 40.0),
                0,
                false,
                false,
            ),
            make_node(
                11,
                UiRect::new(80.0, 80.0, 0.0, 40.0),
                UiRect::new(80.0, 80.0, 40.0, 40.0),
                0,
                false,
                false,
            ),
        ];
        let findings = check_resolved_ui(&nodes, [1280, 720]);
        assert!(findings.iter().any(|f| f.code == DiagCode::FIELD_NONFINITE));
        assert!(findings.iter().any(|f| f.code == DiagCode::UI_ZERO_AREA));
    }
}
