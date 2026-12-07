use std::collections::BTreeMap;

use super::InputBindingsManager;

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct ScreenPolicy {
    pub modal: bool,
    pub pauses_sim: bool,
    pub show_cursor: bool,
}

struct ScreenEntry {
    id: String,
    focus: Option<u32>,
}

#[derive(Default)]
pub struct ScreenManager {
    screens: BTreeMap<String, (ScreenPolicy, Vec<u32>)>,
    stack: Vec<ScreenEntry>,
    pub(super) revision: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScreenError {
    DuplicateScreen,
    UnknownScreen,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EscapeAction {
    CancelledBinding,
    ClosedScreen,
    Unhandled,
}

impl ScreenManager {
    pub fn register(
        &mut self,
        id: impl Into<String>,
        policy: ScreenPolicy,
    ) -> Result<(), ScreenError> {
        let id = id.into();
        if self.screens.contains_key(&id) {
            return Err(ScreenError::DuplicateScreen);
        }
        self.screens.insert(id, (policy, Vec::new()));
        Ok(())
    }

    /// Provide the current enabled controls in keyboard traversal order.
    pub fn set_focus_order(&mut self, id: &str, controls: Vec<u32>) -> Result<(), ScreenError> {
        let (_, order) = self.screens.get_mut(id).ok_or(ScreenError::UnknownScreen)?;
        *order = controls;
        for entry in self.stack.iter_mut().filter(|entry| entry.id == id) {
            if !entry.focus.is_some_and(|focus| order.contains(&focus)) {
                entry.focus = order.first().copied();
            }
        }
        Ok(())
    }

    fn entry(&self, id: &str) -> Result<ScreenEntry, ScreenError> {
        let (_, order) = self.screens.get(id).ok_or(ScreenError::UnknownScreen)?;
        Ok(ScreenEntry {
            id: id.into(),
            focus: order.first().copied(),
        })
    }

    pub fn push(&mut self, id: &str) -> Result<(), ScreenError> {
        if self.active_id() != Some(id) {
            self.stack.push(self.entry(id)?);
            self.revision += 1;
        }
        Ok(())
    }

    pub fn pop(&mut self) -> bool {
        if self.stack.len() < 2 {
            return false;
        }
        self.stack.pop();
        self.revision += 1;
        true
    }

    pub fn replace(&mut self, id: &str) -> Result<(), ScreenError> {
        let entry = self.entry(id)?;
        self.stack.pop();
        self.stack.push(entry);
        self.revision += 1;
        Ok(())
    }

    pub fn clear_to(&mut self, id: &str) -> Result<(), ScreenError> {
        let entry = self.entry(id)?;
        self.stack.clear();
        self.stack.push(entry);
        self.revision += 1;
        Ok(())
    }

    pub fn active_id(&self) -> Option<&str> {
        self.stack.last().map(|entry| entry.id.as_str())
    }

    pub fn active_policy(&self) -> ScreenPolicy {
        self.active_id()
            .map_or(ScreenPolicy::default(), |id| self.screens[id].0)
    }

    pub fn is_paused(&self) -> bool {
        self.stack
            .iter()
            .any(|entry| self.screens[&entry.id].0.pauses_sim)
    }

    pub fn wants_cursor(&self) -> bool {
        self.active_policy().show_cursor
    }

    pub fn focus(&self) -> Option<u32> {
        self.stack.last().and_then(|entry| entry.focus)
    }

    pub fn set_focus(&mut self, focus: u32) -> bool {
        let Some(top) = self.stack.last_mut() else {
            return false;
        };
        if !self.screens[&top.id].1.contains(&focus) {
            return false;
        }
        top.focus = Some(focus);
        true
    }

    pub fn traverse_focus(&mut self, backwards: bool) -> bool {
        let Some(top) = self.stack.last_mut() else {
            return false;
        };
        let (policy, order) = &self.screens[&top.id];
        if !policy.modal || order.is_empty() {
            return false;
        }
        let position = order.iter().position(|id| Some(*id) == top.focus);
        let next = match (position, backwards) {
            (Some(index), true) => (index + order.len() - 1) % order.len(),
            (Some(index), false) => (index + 1) % order.len(),
            (None, true) => order.len() - 1,
            (None, false) => 0,
        };
        top.focus = Some(order[next]);
        true
    }

    pub fn escape(&mut self, bindings: &mut InputBindingsManager) -> EscapeAction {
        if bindings.cancel_capture() {
            EscapeAction::CancelledBinding
        } else if self.active_policy().modal && self.pop() {
            EscapeAction::ClosedScreen
        } else {
            EscapeAction::Unhandled
        }
    }
}
