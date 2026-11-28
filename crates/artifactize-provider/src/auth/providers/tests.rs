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
