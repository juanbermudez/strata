//! Native desktop accessibility adapter (`[SPEC-ORG-44]`).

#[cfg(feature = "a11y-native")]
mod native;
#[cfg(feature = "a11y-native")]
pub use native::A11yBridge;

#[cfg(not(feature = "a11y-native"))]
#[derive(Default)]
pub struct A11yBridge;

#[cfg(not(feature = "a11y-native"))]
impl A11yBridge {
    pub fn apply(&mut self, _diff: &strata_ui::a11y::UiA11yDiff) {}
}

pub fn status() -> Result<(), String> {
    Ok(())
}
