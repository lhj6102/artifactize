use super::*;

#[tokio::test]
async fn the_kept_end_of_a_programs_output_never_starts_inside_a_utf_16_unit() {
    const LIMIT: usize = 64;
    let wide: Vec<u8> = "not signed in\r\n"
        .repeat(LIMIT)
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    // One byte at a time, as a pipe may give it: every cut falls between two reads.
    let (mut writer, reader) = tokio::io::duplex(1);
    let writing = async {
        tokio::io::AsyncWriteExt::write_all(&mut writer, &wide)
            .await
            .unwrap();
        drop(writer);
    };
    let (kept, ()) = tokio::join!(output_end(reader, LIMIT), writing);
    assert!(kept.len() <= LIMIT && !kept.is_empty());
    assert!(kept.len().is_multiple_of(2), "{kept:?}");
    assert!(wide.ends_with(&kept));

    // Only Windows programs write UTF-16.
    #[cfg(windows)]
    assert!(output_text(&kept).ends_with("not signed in\n"));
}
