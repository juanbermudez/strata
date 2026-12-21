//! Accessibility tree and JSON diff wire contract (`[SPEC-ORG-44]`).

use alloc::{string::String, vec::Vec};
use serde::{Deserialize, Serialize};

use crate::{UiNodeId, UiRect};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiA11yRole {
    #[default]
    GenericContainer,
    Window,
    Region,
    Button,
    StaticText,
    TextInput,
    Table,
    Row,
    Cell,
    Image,
    Dialog,
    LiveRegion,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiA11yNode {
    pub id: UiNodeId,
    pub parent: Option<UiNodeId>,
    pub role: UiA11yRole,
    pub name: String,
    pub value: Option<String>,
    pub rect_px: UiRect,
    pub layer: i32,
    pub disabled: bool,
    pub focused: bool,
    pub modal: bool,
    pub live_polite: bool,
    pub children: Vec<UiNodeId>,
    pub table_rows: Vec<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum UiA11yPatch {
    Upsert { node: UiA11yNode },
    Remove { id: UiNodeId },
    Focus { id: Option<UiNodeId> },
    Announce { text: String, assertive: bool },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiA11yDiff {
    pub revision: u64,
    pub patches: Vec<UiA11yPatch>,
}

impl UiA11yDiff {
    pub fn is_empty(&self) -> bool {
        self.patches.is_empty()
    }
}
