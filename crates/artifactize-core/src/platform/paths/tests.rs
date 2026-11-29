use super::*;

#[test]
fn windows_superscript_device_names_are_not_portable() {
    assert!(portable_stem("COM¹").is_err());
    assert!(portable_stem("lPt²").is_err());
    assert!(portable_stem("COM³").is_err());
    assert!(portable_stem("COM⁴").is_ok());
}
