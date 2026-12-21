//! Stateful compiler from `strata_ui::UiScene` to `UiSdfInstance`/`CanvasRow` (`[SPEC-ORG-40]`).

use strata_ui::UiScene;

#[derive(Clone, Debug, Default)]
pub struct UiScenePlan {
    pub instance_count: u32,
    pub surface_px: [u32; 2],
    pub dpi_scale: f32,
}

impl UiScenePlan {
    pub fn is_empty(&self) -> bool {
        self.instance_count == 0
    }
}

#[derive(Clone, Debug, Default)]
pub struct UiCompiler {
    last_surface_px: [u32; 2],
}

impl UiCompiler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn prepare(
        &mut self,
        scene: &UiScene,
        surface_px: [u32; 2],
        dpi_scale: f32,
    ) -> UiScenePlan {
        self.last_surface_px = surface_px;
        UiScenePlan {
            instance_count: if scene.is_empty() {
                0
            } else {
                scene.nodes.len() as u32
            },
            surface_px,
            dpi_scale,
        }
    }

    pub fn last_surface_px(&self) -> [u32; 2] {
        self.last_surface_px
    }
}
