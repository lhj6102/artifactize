use super::*;

#[test]
fn windows_superscript_device_names_are_not_portable() {
    assert!(portable_filename("COM¹").is_err());
    assert!(portable_filename("lPt²").is_err());
    assert!(portable_filename("COM³").is_err());
    assert!(portable_filename("COM⁴").is_ok());
}
