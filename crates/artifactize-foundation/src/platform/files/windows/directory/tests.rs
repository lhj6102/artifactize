use super::*;

/// Encode supplied native records, not iterator cursor/state, into a query response.
fn page(names: &[&str]) -> Page {
    let mut buffer = Page([0; DIRECTORY_PAGE_BYTES]);
    let header = mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    let mut offset = 0;
    for (index, name) in names.iter().enumerate() {
        let name: Vec<_> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let record_bytes = (header + name.len()).next_multiple_of(DIRECTORY_RECORD_ALIGNMENT);
        let record = &mut buffer.0[offset..offset + record_bytes];
        let next = if index + 1 == names.len() {
            0
        } else {
            record_bytes
        };
        write_field(
            record,
            mem::offset_of!(FILE_ID_BOTH_DIR_INFO, NextEntryOffset),
            next,
        );
        write_field(
            record,
            mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileNameLength),
            name.len(),
        );
        record[header..header + name.len()].copy_from_slice(&name);
        offset += record_bytes;
    }
    buffer
}

fn write_field(record: &mut [u8], offset: usize, value: usize) {
    let value = u32::try_from(value).unwrap().to_le_bytes();
    record[offset..offset + value.len()].copy_from_slice(&value);
}

#[test]
fn injected_native_pages_drain_then_continue_without_restarting_or_requerying_eof() {
    let mut replies = std::collections::VecDeque::from([
        (Query::Restart, Some(page(&[".", "..", "a", "b"]))),
        (Query::Continue, Some(page(&["c"]))),
        (Query::Continue, None),
    ]);
    let mut entries = ReadDir::new(move |query, buffer: &mut Page| {
        let (expected, response) = replies.pop_front().expect("query after end-of-directory");
        assert_eq!(query, expected, "native query restart/continuation request");
        match response {
            Some(page) => {
                buffer.0.copy_from_slice(&page.0);
                Ok(())
            }
            None => Err(io::Error::from_raw_os_error(ERROR_NO_MORE_FILES as i32)),
        }
    });
    let observed: Vec<_> = entries
        .by_ref()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(
        observed,
        [
            OsString::from("a"),
            OsString::from("b"),
            OsString::from("c")
        ]
    );
    assert!(entries.next().is_none());
    assert!(entries.next().is_none());
}

#[test]
fn injected_native_query_errors_and_malformed_records_end_iteration() {
    let mut query_error = ReadDir::new(|_, _: &mut Page| {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "query refused",
        ))
    });
    assert_eq!(
        query_error.next().unwrap().err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(query_error.next().is_none());
    assert!(query_error.next().is_none());

    // Odd UTF-16 byte count and a name longer than the supplied native page.
    for length in [3, DIRECTORY_PAGE_BYTES + 2] {
        let mut response = page(&["a"]);
        write_field(
            &mut response.0,
            mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileNameLength),
            length,
        );
        let mut response = Some(response);
        let mut entries = ReadDir::new(move |_, buffer: &mut Page| {
            buffer
                .0
                .copy_from_slice(&response.take().expect("query after malformed record").0);
            Ok(())
        });
        assert_eq!(
            entries.next().unwrap().err().unwrap().to_string(),
            "malformed directory listing"
        );
        assert!(entries.next().is_none());
        assert!(entries.next().is_none());
    }

    // An overlapping, unaligned native offset must end iteration without another query.
    let mut response = page(&["a"]);
    write_field(
        &mut response.0,
        mem::offset_of!(FILE_ID_BOTH_DIR_INFO, NextEntryOffset),
        1,
    );
    let mut response = Some(response);
    let mut entries = ReadDir::new(move |_, buffer: &mut Page| {
        buffer
            .0
            .copy_from_slice(&response.take().expect("query after malformed offset").0);
        Ok(())
    });
    assert_eq!(
        entries.next().unwrap().err().unwrap().to_string(),
        "malformed directory listing"
    );
    assert!(entries.next().is_none());
    assert!(entries.next().is_none());
}
