//! Exact URL names only. Requests never resolve against the host's filesystem.
const FILES: &[(&str, &[u8])] =
    include!(concat!(env!("ARTIFACTIZE_WEB_ROOT"), "/web-dist/files.rs"));

pub(crate) fn get(path: &str) -> Option<(&'static str, &'static [u8])> {
    let (_, bytes) = FILES.iter().find(|(name, _)| *name == path)?;
    let media = match path.rsplit('.').next()? {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    };
    Some((media, bytes))
}
