use alloc::string::String;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MotionTokens {
    pub feedback_ms: u32,
    pub enter_ms: u32,
    pub exit_ms: u32,
    pub camera_focus_ms: u32,
    pub press_scale: f32,
    pub enter_scale: f32,
}

impl Default for MotionTokens {
    fn default() -> Self {
        Self {
            feedback_ms: 120,
            enter_ms: 180,
            exit_ms: 120,
            camera_focus_ms: 260,
            press_scale: 0.97,
            enter_scale: 0.96,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiThemeTokens {
    pub name: String,
    pub reduced_motion: bool,
    pub motion: MotionTokens,
}

impl UiThemeTokens {
    pub fn from_json_str(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }

    pub fn with_reduced_motion(mut self, reduced: bool) -> Self {
        self.reduced_motion = reduced;
        if reduced {
            self.motion.feedback_ms = 0;
            self.motion.enter_ms = 0;
            self.motion.exit_ms = 0;
            self.motion.camera_focus_ms = 0;
            self.motion.press_scale = 1.0;
            self.motion.enter_scale = 1.0;
        }
        self
    }
}
