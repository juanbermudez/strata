use serde_json::{json, Value};

pub(super) struct Table;

impl Table {
    /// Count the encoded row bytes, commas and changing width of remaining.
    pub fn fit(mut value: Value, max_bytes: usize, after: usize) -> Option<String> {
        let rows = std::mem::take(value.get_mut("rows")?.as_array_mut()?);
        let total = rows.len();
        let mut remaining = total.saturating_sub(after);
        value["total"] = json!(total);
        value["after"] = json!(after);
        value["remaining"] = json!(remaining);
        let mut bytes = value.to_string().len();
        if bytes > max_bytes {
            return None;
        }
        let page = value["rows"].as_array_mut()?;
        for row in rows.into_iter().skip(after) {
            let next = remaining - 1;
            bytes += row.to_string().len() + usize::from(!page.is_empty());
            bytes -= remaining.to_string().len() - next.to_string().len();
            if bytes > max_bytes {
                break;
            }
            page.push(row);
            remaining = next;
        }
        value["remaining"] = json!(remaining);
        Some(value.to_string())
    }
}
