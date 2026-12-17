use std::{env, io, path::Path, process::Command};

fn main() -> io::Result<()> {
    // Only a checkout has the UI sources and their builder. A crates.io install
    // embeds exactly the files staged at publication, without running Node.
    let directory = if Path::new("build-web.mjs").try_exists()? {
        println!("cargo:rerun-if-changed=build-web.mjs");
        let status = Command::new("node")
            .args(["build-web.mjs", "--cargo"])
            .status()
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("building the web UI from source requires Node.js: {error}"),
                )
            })?;
        if !status.success() {
            return Err(io::Error::other(format!("web UI build failed: {status}")));
        }
        env::var("OUT_DIR").expect("Cargo sets OUT_DIR")
    } else {
        println!("cargo:rerun-if-changed=web-dist");
        env::var("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR")
    };
    println!("cargo:rustc-env=ARTIFACTIZE_WEB_ROOT={directory}");
    Ok(())
}
