#[test]
fn a_declared_program_is_written_with_forward_slashes() {
    assert_eq!(super::program_text("pnpm"), "pnpm");
    assert_eq!(super::program_text("tools/run.sh"), "tools/run.sh");
    // Windows interprets backslashes as separators; Unix permits them in filenames.
    #[cfg(windows)]
    assert_eq!(super::program_text(r"tools\run.cmd"), "tools/run.cmd");
}
