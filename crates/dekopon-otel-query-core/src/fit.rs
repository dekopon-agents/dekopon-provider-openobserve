use serde_json::{Map, Value};

// A component can't read its own constraint set, so this is a guess at the owner's
// `maxOutputBytes`, which the host enforces.
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 64 * 1024;

pub const MAX_OUTPUT_BYTES_CEILING: usize = 1024 * 1024;

pub const MIN_OUTPUT_BYTES: usize = 1024;

// Keep a prefix of the ordered rows because search relies on an empty truncated result to report
// that the first row alone exceeded the byte budget.
#[must_use]
pub fn fit_rows(mut rows: Vec<Value>, total: Option<u64>, max_bytes: usize) -> Value {
    let fetched = rows.len();
    loop {
        let candidate = envelope(&rows, fetched, total);
        if serialized_len(&candidate) <= max_bytes || rows.is_empty() {
            return candidate;
        }
        rows.pop();
    }
}

#[must_use]
pub fn fit_object(mut object: Map<String, Value>, trimmable: &str) -> Value {
    let ceiling = object
        .get("maxOutputBytes")
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or(DEFAULT_MAX_OUTPUT_BYTES);
    object.remove("maxOutputBytes");
    let mut omitted = 0_u64;
    loop {
        let mut candidate = object.clone();
        candidate.insert("truncated".to_owned(), Value::Bool(omitted > 0));
        if omitted > 0 {
            candidate.insert("omittedRows".to_owned(), Value::from(omitted));
        }
        let value = Value::Object(candidate);
        if serialized_len(&value) <= ceiling {
            return value;
        }
        let Some(entries) = object.get_mut(trimmable).and_then(Value::as_object_mut) else {
            return value;
        };
        let Some(last) = entries.keys().next_back().cloned() else {
            return value;
        };
        entries.remove(&last);
        omitted += 1;
    }
}

#[must_use]
pub fn serialized_len(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}

fn envelope(rows: &[Value], fetched: usize, total: Option<u64>) -> Value {
    let omitted = fetched.saturating_sub(rows.len());
    let omitted = u64::try_from(omitted).unwrap_or(u64::MAX);
    let Some(total) = total else {
        return serde_json::json!({
            "rows": rows,
            "returned": rows.len(),
            "total": Value::Null,
            "truncated": true,
            "omittedRows": Value::Null,
        });
    };
    let fetched = u64::try_from(fetched).unwrap_or(u64::MAX);
    serde_json::json!({
        "rows": rows,
        "returned": rows.len(),
        "total": total,
        "truncated": omitted > 0 || fetched < total,
        "omittedRows": omitted + total.saturating_sub(fetched),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, Value, json};

    use super::{fit_object, fit_rows, serialized_len};

    fn rows(count: usize) -> Vec<Value> {
        (0..count)
            .map(|index| json!({"traceId": format!("{index:032x}"), "durationMs": index}))
            .collect()
    }

    #[test]
    fn a_result_that_fits_is_returned_whole() {
        let fitted = fit_rows(rows(3), Some(3), 64 * 1024);
        assert_eq!(fitted["returned"], 3);
        assert_eq!(fitted["total"], 3);
        assert_eq!(fitted["truncated"], false);
        assert_eq!(fitted["omittedRows"], 0);
    }

    #[test]
    fn a_store_with_more_rows_than_the_limit_is_reported_as_truncated() {
        let fitted = fit_rows(rows(5), Some(1_873), 64 * 1024);
        assert_eq!(fitted["returned"], 5);
        assert_eq!(fitted["total"], 1_873);
        assert_eq!(fitted["truncated"], true);
        assert_eq!(fitted["omittedRows"], 1_868);
    }

    #[test]
    fn rows_are_dropped_from_the_tail_until_the_envelope_fits() {
        let fitted = fit_rows(rows(200), Some(200), 2_048);
        let returned = fitted["returned"].as_u64().expect("a count");
        assert!(returned > 0 && returned < 200, "{returned}");
        assert_eq!(fitted["truncated"], true);
        assert_eq!(fitted["omittedRows"], 200 - returned);
        assert!(serialized_len(&fitted) <= 2_048);
        assert_eq!(
            fitted["rows"].as_array().expect("rows").len() as u64,
            returned
        );
    }

    #[test]
    fn an_unknown_total_is_truncated_with_null_counts() {
        let fitted = fit_rows(rows(200), None, 2_048);
        assert_eq!(fitted["truncated"], true);
        assert!(fitted["total"].is_null());
        assert!(fitted["omittedRows"].is_null());
        assert!(fitted["returned"].as_u64().expect("a count") < 200);
        assert!(serialized_len(&fitted) <= 2_048);
        let small = fit_rows(rows(3), None, 64 * 1024);
        assert_eq!(small["returned"], 3);
        assert_eq!(small["truncated"], true);
    }

    #[test]
    fn an_object_shape_trims_its_unbounded_map() {
        let mut capabilities = Map::new();
        for index in 0..200 {
            capabilities.insert(format!("provider.capability-{index:03}"), json!(index));
        }
        let mut object = Map::new();
        object.insert("agent".to_owned(), json!("reviewer"));
        object.insert("capabilities".to_owned(), Value::Object(capabilities));
        object.insert("maxOutputBytes".to_owned(), json!(2_048));

        let fitted = fit_object(object, "capabilities");
        assert_eq!(fitted["truncated"], true);
        assert!(fitted["omittedRows"].as_u64().expect("a count") > 0);
        assert!(serialized_len(&fitted) <= 2_048);
        assert_eq!(fitted["agent"], "reviewer");
        assert!(
            fitted.get("maxOutputBytes").is_none(),
            "the knob is internal"
        );
    }
}
