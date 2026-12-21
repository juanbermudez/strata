//! Offline provenance policy, applied to every upstream stage.

use strata_spec::assets::LicenseClass;

pub fn check_license_classes(
    profile: &str,
    classes: &[LicenseClass],
) -> super::Result<Vec<String>> {
    if !matches!(profile, "dev" | "ship") {
        return Err(format!("invalid cook profile {profile:?}").into());
    }
    let mut warnings = Vec::new();
    let classes = if classes.is_empty() {
        &[LicenseClass::Unknown]
    } else {
        classes
    };
    for class in classes {
        if matches!(class, LicenseClass::Restricted | LicenseClass::Unknown) {
            let message = format!("ASSET_LICENSE_CLASS: {class:?} upstream stage");
            if profile == "ship" {
                return Err(message.into());
            }
            warnings.push(message);
        }
    }
    Ok(warnings)
}
