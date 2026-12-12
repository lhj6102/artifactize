use super::*;

#[test]
fn prune_refuses_parent_traversal_even_when_it_would_cancel_a_component() {
    for path in ["child/../state", "../state"] {
        assert!(matches!(
            absolute_without_links(Path::new(path)),
            Err(LinkedPath::ParentTraversal)
        ));
    }
}

#[test]
fn windows_superscript_device_names_are_not_portable() {
    assert!(portable_stem("COM¹").is_err());
    assert!(portable_stem("lPt²").is_err());
    assert!(portable_stem("COM³").is_err());
    assert!(portable_stem("COM⁴").is_ok());
}
