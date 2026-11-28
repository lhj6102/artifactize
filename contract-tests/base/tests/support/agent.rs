fn main() -> std::io::Result<()> {
    let program = std::env::current_exe()?;
    std::fs::write(program.with_file_name("agent-invoked"), b"invoked")
}
