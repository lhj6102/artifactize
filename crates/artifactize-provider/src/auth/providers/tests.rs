use super::*;

#[test]
fn key_availability_keeps_the_wire_fields_for_each_state() {
    for (availability, source, saved) in [
        (KeyAvailability::Absent, "absent", false),
        (KeyAvailability::Saved, "saved", true),
        (
            KeyAvailability::Environment { saved: false },
            "environment",
            false,
        ),
        (
            KeyAvailability::Environment { saved: true },
            "environment",
            true,
        ),
    ] {
        let provider = HttpProvider::Openai;
        let variable = key_variable(provider).unwrap();
        let key = KeyStatus {
            provider,
            variable,
            availability,
        };
        assert_eq!(
            serde_json::to_value(key).unwrap(),
            serde_json::json!({"provider":"openai", "variable":variable, "source":source, "saved":saved}),
        );
    }
}

#[test]
fn a_refused_provider_document_does_not_hide_its_intact_keys_from_scrubbing() {
    use std::io::Write;

    let root = tempfile::tempdir().unwrap();
    let location = Location::beside(&root.path().join("fixture")).unwrap();
    let credentials = Storage::new(&location).unwrap();
    let mut file = artifactize_foundation::platform::private::create_private_file(
        &credentials.directory.join(FILE),
    )
    .unwrap();
    file.write_all(br#"{"keys":{"openai":"fixture-saved-secret"},"extra":true}"#)
        .unwrap();
    drop(file);
    assert!(
        list(&location).is_err(),
        "invalid configuration stays refused"
    );
    let inventory = crate::secret::Inventory::read(Some(&location), None);
    assert_eq!(
        inventory.scrub("before fixture-saved-secret after"),
        "before [REDACTED] after"
    );
}
