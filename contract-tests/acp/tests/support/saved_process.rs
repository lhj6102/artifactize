//! Observe this test process's birth token through the same native convention as Claude Code.

#[cfg(target_os = "linux")]
pub fn claude_birth() -> (&'static str, String) {
    let pid = std::process::id();
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    // See proc(5): field 22 lies nineteen fields past the final ')' of comm (field 2).
    let start = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .nth(19)
        .unwrap();
    ("procStart", start.into())
}

#[cfg(target_os = "macos")]
pub fn claude_birth() -> (&'static str, String) {
    let start = std::process::Command::new("/bin/ps")
        .args(["-o", "lstart=", "-p", &std::process::id().to_string()])
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .output()
        .unwrap();
    ("procStart", stamp(start))
}

#[cfg(windows)]
pub fn claude_birth() -> (&'static str, String) {
    let command = format!(
        "(Get-Process -Id {}).StartTime.ToFileTimeUtc()",
        std::process::id()
    );
    let powershell = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let start = std::process::Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-Command", &command])
        .output()
        .unwrap();
    ("procStartFt", stamp(start))
}

#[cfg(any(target_os = "macos", windows))]
fn stamp(output: std::process::Output) -> String {
    assert!(
        output.status.success(),
        "native process observation: {:?}",
        output.stderr
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

pub fn isolated_home_and_temp(
    child: &mut std::process::Command,
    home: &std::path::Path,
    probes: &std::path::Path,
) {
    #[cfg(unix)]
    child.env("HOME", home).env("TMPDIR", probes);
    #[cfg(windows)]
    child
        .env("USERPROFILE", home)
        .env("TMP", probes)
        .env("TEMP", probes);
}
