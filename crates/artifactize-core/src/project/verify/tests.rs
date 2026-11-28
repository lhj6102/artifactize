use super::Error;
use crate::types::FailureCode;

#[test]
fn failure_identity_comes_from_the_variant_not_owner_diagnostic_text() {
    let preparation = Error::Preparation("INPUT_CHANGED: text from a command".into());
    assert_eq!(preparation.code(), FailureCode::PreparationFailed);
    let changed = Error::InputChanged("declarations changed after acceptance.".into());
    assert_eq!(changed.code(), FailureCode::InputChanged);
    assert_eq!(
        changed.to_string(),
        "INPUT_CHANGED: declarations changed after acceptance."
    );
}
