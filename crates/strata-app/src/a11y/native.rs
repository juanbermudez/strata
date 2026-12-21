use std::collections::{BTreeMap, BTreeSet};

use accesskit::{Action, Live, Node, NodeId, Rect, Role, TreeId, TreeInfo, TreeUpdate};
use strata_ui::{
    a11y::{UiA11yDiff, UiA11yNode, UiA11yPatch, UiA11yRole},
    UiNodeId,
};

/// A stable window owns the forest, including when a modal replaces every root.
const ROOT: NodeId = NodeId(u32::MAX as u64 + 1);

fn id(node: UiNodeId) -> NodeId {
    NodeId(u64::from(node.0))
}

fn convert(source: &UiA11yNode) -> Node {
    let role = match source.role {
        UiA11yRole::GenericContainer => Role::GenericContainer,
        UiA11yRole::Window => Role::Window,
        UiA11yRole::Region => Role::Region,
        UiA11yRole::Button => Role::Button,
        UiA11yRole::StaticText => Role::Label,
        UiA11yRole::TextInput => Role::TextInput,
        UiA11yRole::Table => Role::Table,
        UiA11yRole::Row => Role::Row,
        UiA11yRole::Cell => Role::Cell,
        UiA11yRole::Image => Role::Image,
        UiA11yRole::Dialog => Role::Dialog,
        UiA11yRole::LiveRegion => Role::Status,
    };
    let mut node = Node::new(role);
    let rect = source.rect_px;
    node.set_bounds(Rect::new(
        rect.x.into(),
        rect.y.into(),
        rect.right().into(),
        rect.bottom().into(),
    ));
    if role == Role::Label && source.value.is_none() {
        node.set_value(source.name.as_str());
    } else if !source.name.is_empty() {
        node.set_label(source.name.as_str());
    }
    if let Some(value) = &source.value {
        node.set_value(value.as_str());
    }
    if source.disabled {
        node.set_disabled();
    } else if matches!(role, Role::Button | Role::TextInput) {
        node.add_action(Action::Focus);
        if role == Role::Button {
            node.add_action(Action::Click);
        }
    }
    if source.modal {
        node.set_modal();
    }
    if source.live_polite {
        node.set_live(Live::Polite);
    } else if source.role == UiA11yRole::LiveRegion {
        node.set_live(Live::Assertive);
    }
    node.set_children(source.children.iter().copied().map(id).collect::<Vec<_>>());
    node
}

/// Retains native nodes for incremental parent edits and adapter reactivation.
pub struct A11yBridge {
    nodes: BTreeMap<NodeId, Node>,
    parents: BTreeMap<NodeId, NodeId>,
    focus: NodeId,
    next_id: u64,
    announcements: Vec<NodeId>,
    initialized: bool,
}

impl Default for A11yBridge {
    fn default() -> Self {
        Self {
            nodes: BTreeMap::from([(ROOT, Node::new(Role::Window))]),
            parents: BTreeMap::new(),
            focus: ROOT,
            next_id: ROOT.0 + 1,
            announcements: Vec::new(),
            initialized: false,
        }
    }
}

impl A11yBridge {
    fn insert_generated(&mut self, node: Node, changed: &mut BTreeSet<NodeId>) -> NodeId {
        let key = NodeId(self.next_id);
        self.next_id += 1;
        self.nodes.insert(key, node);
        changed.insert(key);
        key
    }

    fn append_rows(
        &mut self,
        table: &mut Node,
        rows: &[Vec<String>],
        changed: &mut BTreeSet<NodeId>,
    ) {
        table.set_row_count(rows.len());
        table.set_column_count(rows.iter().map(Vec::len).max().unwrap_or(0));
        for (r, values) in rows.iter().enumerate() {
            let mut row = Node::new(Role::Row);
            row.set_row_index(r);
            for (c, value) in values.iter().enumerate() {
                let mut cell = Node::new(Role::Cell);
                cell.set_row_index(r);
                cell.set_column_index(c);
                cell.set_value(value.as_str());
                row.push_child(self.insert_generated(cell, changed));
            }
            table.push_child(self.insert_generated(row, changed));
        }
    }

    fn attach(&mut self, key: NodeId, parent: NodeId, changed: &mut BTreeSet<NodeId>) {
        if let Some(old) = self.parents.insert(key, parent) {
            if old == parent {
                return;
            }
            if let Some(node) = self.nodes.get_mut(&old) {
                let mut children = node.children().to_vec();
                children.retain(|&child| child != key);
                node.set_children(children);
                changed.insert(old);
            }
        }
        if let Some(node) = self.nodes.get_mut(&parent) {
            if parent == ROOT || !node.children().contains(&key) {
                node.push_child(key);
                changed.insert(parent);
            }
        }
    }

    /// AccessKit removes a subtree when its parent stops referencing it.
    fn prune(&mut self, changed: &mut BTreeSet<NodeId>) {
        let mut reachable = BTreeSet::new();
        let mut pending = vec![ROOT];
        while let Some(key) = pending.pop() {
            if !reachable.insert(key) {
                continue;
            }
            let node = &self.nodes[&key];
            let start = pending.len();
            pending.extend(
                node.children()
                    .iter()
                    .filter(|child| self.nodes.contains_key(child)),
            );
            if pending.len() - start != node.children().len() {
                self.nodes
                    .get_mut(&key)
                    .unwrap()
                    .set_children(pending[start..].to_vec());
                changed.insert(key);
            }
        }
        self.nodes.retain(|key, _| reachable.contains(key));
        self.parents.retain(|key, _| reachable.contains(key));
    }

    fn ingest(&mut self, diff: &UiA11yDiff) -> BTreeSet<NodeId> {
        let mut changed = BTreeSet::new();
        let mut links = Vec::new();
        let mut structural = false;
        if diff
            .patches
            .iter()
            .any(|p| matches!(p, UiA11yPatch::Announce { .. }))
        {
            for key in self.announcements.drain(..) {
                self.nodes.remove(&key);
            }
            structural = true;
        }
        for patch in &diff.patches {
            match patch {
                UiA11yPatch::Upsert { node } => {
                    let key = id(node.id);
                    let mut native = convert(node);
                    if !node.table_rows.is_empty() {
                        self.append_rows(&mut native, &node.table_rows, &mut changed);
                    }
                    if node.focused {
                        self.focus = key;
                    } else if self.focus == key {
                        self.focus = ROOT;
                    }
                    let parent = node.parent.map(id).unwrap_or(ROOT);
                    if self.parents.get(&key) != Some(&parent) {
                        links.push((key, parent));
                    }
                    let old = self.nodes.get(&key);
                    structural |= old.is_none_or(|old| old.children() != native.children());
                    if old != Some(&native) {
                        self.nodes.insert(key, native);
                        changed.insert(key);
                    }
                }
                UiA11yPatch::Remove { id: removed } => {
                    self.nodes.remove(&id(*removed));
                    structural = true;
                }
                UiA11yPatch::Focus { id: target } => self.focus = target.map(id).unwrap_or(ROOT),
                UiA11yPatch::Announce { text, assertive } => {
                    let mut status = Node::new(Role::Status);
                    status.set_label(text.as_str());
                    status.set_live(if *assertive {
                        Live::Assertive
                    } else {
                        Live::Polite
                    });
                    let key = self.insert_generated(status, &mut changed);
                    self.announcements.push(key);
                    links.push((key, ROOT));
                }
            }
        }
        for (key, parent) in links {
            self.attach(key, parent, &mut changed);
            structural = true;
        }
        if structural {
            self.prune(&mut changed);
        }
        if !self.nodes.contains_key(&self.focus) {
            self.focus = ROOT;
        }
        changed
    }

    /// Apply patches in capture order. Only changed, still reachable nodes are sent.
    pub fn apply(&mut self, diff: &UiA11yDiff) -> TreeUpdate {
        let changed = self.ingest(diff);
        self.update(changed)
    }

    fn update(&mut self, changed: BTreeSet<NodeId>) -> TreeUpdate {
        if !self.initialized {
            self.initialized = true;
            return self.full_tree();
        }
        TreeUpdate {
            nodes: changed
                .into_iter()
                .filter_map(|key| self.nodes.get(&key).map(|node| (key, node.clone())))
                .collect(),
            tree: None,
            tree_id: TreeId::ROOT,
            focus: self.focus,
        }
    }

    /// Supply this snapshot on AccessKit's InitialTreeRequested event.
    pub fn full_tree(&self) -> TreeUpdate {
        TreeUpdate {
            nodes: self
                .nodes
                .iter()
                .map(|(&key, node)| (key, node.clone()))
                .collect(),
            tree: Some(TreeInfo::new(ROOT)),
            tree_id: TreeId::ROOT,
            focus: self.focus,
        }
    }

    pub fn publish(&mut self, adapter: &mut accesskit_winit::Adapter, diff: &UiA11yDiff) {
        let changed = self.ingest(diff);
        let mut active = false;
        adapter.update_if_active(|| {
            active = true;
            self.update(changed)
        });
        self.initialized = active;
    }
}
