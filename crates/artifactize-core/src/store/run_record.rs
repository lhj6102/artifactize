//! A saved Run is two rows. `runs.data` holds its changing state, and `run_definitions` holds
//! its definitions, which are fixed for the Run's life and can be hundreds of megabytes for a
//! catalog of Artifacts. The definitions are written once, with the Run; saving the Run again
//! writes only its state, and only a reader that opens the Run decodes its definitions.
//!
//! A definitions row keeps only what is the Run's own and names a body in
//! `definition_records` that Runs over the same declarations share ([`records`]).
pub(super) mod records;

use super::{Run, Unreadable, definitions::Definitions, receipts::Error, unreadable::decode};
use crate::types::{RunId, Sha256Digest};
use rusqlite::{OptionalExtension, params};
use std::collections::HashMap;

/// The Run's state as `runs.data` keeps it: the whole Run but its definitions, and RUNNING
/// while it is open, since readers derive WAITING_HUMAN from its requests.
pub(super) fn state_text(run: &Run) -> Result<String, serde_json::Error> {
    let mut state = run.clone();
    state.definitions = Definitions::default();
    state.state = state.state.with_signoffs(false);
    serde_json::to_string(&state)
}

/// Save a new Run: its state row and, when it has them, its definitions.
pub(super) fn insert(db: &rusqlite::Connection, run: &Run) -> Result<(), Error> {
    db.execute(
        "INSERT INTO runs(id,repo,status,data,request_key) VALUES (?,?,?,?,?)",
        params![
            run.id,
            crate::platform::path_text(&run.repo_path),
            run.status().saved(),
            state_text(run)?,
            run.request_key
        ],
    )?;
    if run.definitions.graph().is_some() {
        let text = serde_json::to_string(&run.definitions)?;
        let (data, body) = share(db, &text)?;
        db.execute(
            "INSERT INTO run_definitions(run_id,data,body) VALUES (?,?,?)",
            params![run.id, data, body.as_ref().map(Sha256Digest::as_str)],
        )?;
    }
    Ok(())
}

/// Save the shared part of definitions `text`, and return what the Run's row keeps: its head
/// and body, or the whole text and no body when the text does not split.
pub(super) fn share<'a>(
    db: &rusqlite::Connection,
    text: &'a str,
) -> Result<(std::borrow::Cow<'a, str>, Option<Sha256Digest>), Error> {
    let Some(split) = records::split(text) else {
        return Ok((text.into(), None));
    };
    let mut save = db.prepare_cached(
        "INSERT INTO definition_records(hash,data) VALUES (?,?) ON CONFLICT(hash) DO NOTHING",
    )?;
    for record in split.records.iter().chain([&split.body]) {
        save.execute(params![record.hash.as_str(), record.text.as_ref()])?;
    }
    Ok((split.head.into(), Some(split.body.hash)))
}

/// The definitions of Run `id` as it was saved, from its row's `data` and `body`.
pub(super) fn text(
    db: &rusqlite::Connection,
    id: &str,
    data: String,
    body: Option<String>,
) -> Result<Result<String, Unreadable>, Error> {
    #[cfg(test)]
    crate::performance::run_definition_read();
    let Some(body) = body else {
        return Ok(Ok(data));
    };
    let unreadable = |reason: String| Unreadable {
        kind: "run".into(),
        id: id.to_owned(),
        reason,
    };
    let saved: Option<String> = db
        .query_row(
            "SELECT data FROM definition_records WHERE hash=?",
            [&body],
            |row| row.get(0),
        )
        .optional()?;
    let Some(saved) = saved else {
        return Ok(Err(unreadable(format!(
            "missing saved definition record {body}"
        ))));
    };
    let named = match records::named(&saved) {
        Ok(named) => named,
        Err(reason) => return Ok(Err(unreadable(reason))),
    };
    let mut statement = db.prepare_cached(
        "SELECT hash,data FROM definition_records WHERE hash IN (SELECT value FROM json_each(?))",
    )?;
    let found = statement
        .query_map([serde_json::to_string(&named)?], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .filter_map(|row| match row {
            Ok((hash, data)) => hash.parse().ok().map(|hash| Ok((hash, data))),
            Err(error) => Some(Err(error)),
        })
        .collect::<Result<HashMap<Sha256Digest, String>, _>>()?;
    Ok(records::assemble(&data, &saved, &found).map_err(unreadable))
}

/// Save the Run's changed state. Its definitions were written with the Run and stay.
pub(super) fn update(db: &rusqlite::Connection, run: &Run) -> Result<(), Error> {
    db.execute(
        "UPDATE runs SET status=?,data=? WHERE id=?",
        params![run.status().saved(), state_text(run)?, run.id],
    )?;
    Ok(())
}

/// Decode a Run from its saved state and definitions, or none when it was saved without any.
pub(super) fn whole(id: &str, state: &str, definitions: Option<&str>) -> Result<Run, Unreadable> {
    let mut run: Run = decode("run", id, state)?;
    if let Some(definitions) = definitions {
        run.definitions = decode("run", id, definitions)?;
    }
    Ok(run)
}

/// The Run's definitions, or none when it was saved without any.
pub(super) fn definitions(
    db: &rusqlite::Connection,
    id: &RunId,
) -> Result<Result<Definitions, Unreadable>, Error> {
    let row: Option<(String, Option<String>)> = db
        .query_row(
            "SELECT data,body FROM run_definitions WHERE run_id=?",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((data, body)) = row else {
        return Ok(Ok(Definitions::default()));
    };
    Ok(text(db, id, data, body)?.and_then(|text| decode("run", id, &text)))
}

/// The definition files Run `id` read, in saved order; none for a Run saved without them.
pub(super) fn sources(
    db: &rusqlite::Connection,
    id: &RunId,
) -> Result<Result<Option<Vec<super::definitions::Source>>, Unreadable>, Error> {
    let row: Option<(String, Option<String>)> = db
        .query_row(
            "SELECT data,body FROM run_definitions WHERE run_id=?",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let unreadable = |reason: String| Unreadable {
        kind: "run".into(),
        id: id.to_string(),
        reason,
    };
    let Some((data, body)) = row else {
        return Ok(Ok(None));
    };
    // Definitions kept whole hold their files among them.
    let Some(body) = body else {
        return Ok(decode::<Definitions>("run", id.as_str(), &data)
            .map(|definitions| definitions.graph().and_then(|graph| graph.sources.clone())));
    };
    let saved: Option<String> = db
        .query_row(
            "SELECT data FROM definition_records WHERE hash=?",
            [&body],
            |row| row.get(0),
        )
        .optional()?;
    let Some(saved) = saved else {
        return Ok(Err(unreadable(format!(
            "missing saved definition record {body}"
        ))));
    };
    let hashes = match records::sources(&saved) {
        Ok(Some(hashes)) => hashes,
        Ok(None) => return Ok(Ok(None)),
        Err(reason) => return Ok(Err(unreadable(reason))),
    };
    let mut statement = db.prepare_cached(
        "SELECT hash,data FROM definition_records WHERE hash IN (SELECT value FROM json_each(?))",
    )?;
    let found = statement
        .query_map([serde_json::to_string(&hashes)?], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .filter_map(|row| match row {
            Ok((hash, data)) => hash.parse().ok().map(|hash| Ok((hash, data))),
            Err(error) => Some(Err(error)),
        })
        .collect::<Result<HashMap<Sha256Digest, String>, _>>()?;
    Ok(hashes
        .iter()
        .map(|hash| {
            let text = found
                .get(hash)
                .ok_or_else(|| unreadable(format!("missing saved definition record {hash}")))?;
            decode("run", id.as_str(), text)
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some))
}

/// The whole Run: its state and its definitions.
pub(super) fn load(db: &rusqlite::Connection, id: &RunId) -> Result<Run, Error> {
    let (state, definitions, body): (String, Option<String>, Option<String>) = db.query_row(
        "SELECT r.data,d.data,d.body FROM runs r LEFT JOIN run_definitions d ON d.run_id=r.id WHERE r.id=?",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let definitions = definitions
        .map(|data| text(db, id, data, body))
        .transpose()?
        .transpose();
    definitions
        .and_then(|definitions| whole(id, &state, definitions.as_deref()))
        .map_err(|unreadable| Error::Invalid(unreadable.to_string()))
}

#[cfg(test)]
mod tests;
