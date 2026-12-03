//! Earlier state schemas, made from a current state, for upgrade tests.

/// Turn a schema-9 state into schema 8: a Run's definitions go back into its record, and the
/// revisions, their triggers and their indexes go away. The caller sets `user_version`.
pub const EIGHT: &str = "DROP TRIGGER run_revision; DROP TRIGGER request_revision; DROP TRIGGER execution_revision;
    DROP INDEX request_status; DROP INDEX request_marks; DROP INDEX request_execution; DROP INDEX request_claim; DROP INDEX execution_marks;
    UPDATE runs SET data=json_set(data,'$.definitions',json((SELECT d.data FROM run_definitions d WHERE d.run_id=runs.id))) WHERE id IN (SELECT run_id FROM run_definitions);
    DROP TABLE run_definitions;
    ALTER TABLE runs DROP COLUMN revision; ALTER TABLE requests DROP COLUMN revision; ALTER TABLE executions DROP COLUMN revision;";

/// Drop tables introduced after schema 10 before opening a fixture as that version.
pub const TEN: &str = "DROP TABLE review_drafts;";

/// Turn a schema-15 state into schema 14: each Run's definitions are saved whole in its row
/// again, and the shared definition records and the Review order column go away. The caller
/// sets `user_version`.
pub fn fourteen(db: &rusqlite::Connection) {
    use serde_json::{Map, Value};
    let record = |hash: &str| -> Value {
        let text: String = db
            .query_row(
                "SELECT data FROM definition_records WHERE hash=?",
                [hash],
                |row| row.get(0),
            )
            .unwrap();
        serde_json::from_str(&text).unwrap()
    };
    let rows: Vec<(String, String, String)> = db
        .prepare("SELECT run_id,data,body FROM run_definitions WHERE body IS NOT NULL")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for (run, head, body) in rows {
        let mut whole: Map<String, Value> = serde_json::from_str(&head).unwrap();
        let Value::Object(body) = record(&body) else {
            panic!("a definition body is an object")
        };
        for (key, value) in body {
            let value = match key.as_str() {
                "artifacts" => Value::Object(
                    value
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|pair| {
                            let name = pair[0].as_str().unwrap().to_owned();
                            (name, record(pair[1].as_str().unwrap()))
                        })
                        .collect(),
                ),
                "evals" | "relations" => Value::Array(
                    value
                        .as_array()
                        .unwrap()
                        .iter()
                        .flat_map(|hash| {
                            let Value::Array(items) = record(hash.as_str().unwrap()) else {
                                panic!("a definition group is a list")
                            };
                            items
                        })
                        .collect(),
                ),
                // The definition files the Run read, one record each.
                "sources" => Value::Array(
                    value
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|hash| record(hash.as_str().unwrap()))
                        .collect(),
                ),
                "whole" => {
                    whole.extend(value.as_object().unwrap().clone());
                    continue;
                }
                key => panic!("unknown definition body member {key}"),
            };
            whole.insert(key, value);
        }
        db.execute(
            "UPDATE run_definitions SET data=?,body=NULL WHERE run_id=?",
            [serde_json::to_string(&whole).unwrap(), run],
        )
        .unwrap();
    }
    db.execute_batch(
        "DROP INDEX request_listed; ALTER TABLE requests DROP COLUMN listed;
        ALTER TABLE run_definitions DROP COLUMN body; DROP TABLE definition_records;",
    )
    .unwrap();
}
