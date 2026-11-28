use super::should_pause;

#[test]
fn only_owned_console_help_with_console_input_pauses() {
    for (owns_console, has_args, stdin_is_console, expected) in [
        (false, false, false, false),
        (false, false, true, false),
        (false, true, false, false),
        (false, true, true, false),
        (true, false, false, false),
        (true, false, true, true),
        (true, true, false, false),
        (true, true, true, false),
    ] {
        assert_eq!(
            should_pause(owns_console, has_args, stdin_is_console),
            expected,
            "owns_console={owns_console}, has_args={has_args}, stdin_is_console={stdin_is_console}"
        );
    }
}
