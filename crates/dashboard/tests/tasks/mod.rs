//! Tasks as a server would send them.

/// The last note on a task.
#[derive(Clone, Copy)]
pub struct NoteRow<'a> {
    pub text: &'a str,
    pub author: &'a str,
    pub received_at: Option<i64>,
}

#[derive(Clone, Copy)]
pub struct Row<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub state: &'a str,
    pub owner: Option<&'a str>,
    pub version: i64,
    pub lease_until: Option<i64>,
    pub updated_at: Option<i64>,
    pub note: Option<NoteRow<'a>>,
}

pub fn open(id: &str) -> Row<'_> {
    Row {
        id,
        title: "T",
        state: "open",
        owner: None,
        version: 0,
        lease_until: None,
        updated_at: None,
        note: None,
    }
}

/// The reply to `list_tasks`, with the end of the line.
pub fn list(rows: &[Row<'_>]) -> String {
    let rows: Vec<String> = rows
        .iter()
        .map(|row| {
            let number = |n: Option<i64>| n.map_or("null".to_owned(), |n| n.to_string());
            format!(
                r#"{{"id":{},"title":{},"state":{},"owner":{},"version":{},"lease_until":{},"updated_at":{}}}"#,
                string(row.id),
                string(row.title),
                string(row.state),
                row.owner.map_or("null".to_owned(), string),
                row.version,
                number(row.lease_until),
                number(row.updated_at),
            )
        })
        .collect();
    format!("{{\"tasks\":[{}]}}\n", rows.join(","))
}

/// The text in JSON.
pub fn string(s: &str) -> String {
    let escape = |unit: u16| match u8::try_from(unit).map(char::from) {
        Ok(c) if c.is_ascii_alphanumeric() => c.to_string(),
        _ => format!("\\u{unit:04x}"),
    };
    format!("\"{}\"", s.encode_utf16().map(escape).collect::<String>())
}
