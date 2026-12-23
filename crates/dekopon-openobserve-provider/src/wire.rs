//! The OpenObserve `_search` wire: one POST, one JSON envelope, one `hits` array.
//!
//! `POST <base>/api/<org>/_search?type=traces|logs` with
//! `{"query":{"sql":…,"start_time":<µs>,"end_time":<µs>,"from":0,"size":N}}`. That is the shape
//! dekopon's own `examples/otel-traces/smoke-test.sh` has used since the telemetry stack landed, so
//! it is a shape with a working witness rather than one read off a docs page.
//!
//! No `authorization` header is ever set here. The credential is a DRN-bound Basic header injected
//! inside the broker's native HTTP engine, for destinations inside its binding, where no guest can
//! observe it — and the host rejects an `authorization` header from a guest by construction rather
//! than overwriting it.

use dekopon_otel_query_core::query::{QueryError, Scope, Signal};
use dekopon_otel_query_core::window::Window;
use dekopon_provider_sdk::provider::{Header, Request, Response, method};
use serde_json::Value;

/// Builds one `_search` request.
pub(crate) fn search(
    scope: &Scope,
    signal: Signal,
    sql: &str,
    window: Window,
    size: u32,
) -> Result<Request, QueryError> {
    let uri = format!(
        "{}/api/{}/_search?type={}",
        scope.url,
        scope.org,
        signal.as_str()
    );
    let body = serde_json::to_vec(&serde_json::json!({
        "query": {
            "sql": sql,
            "start_time": window.start_us(),
            "end_time": window.end_us(),
            "from": 0,
            "size": size,
        }
    }))
    .map_err(|error| {
        QueryError::invalid(format!("the request body would not serialize: {error}"))
    })?;
    let request = Request::new(method::POST, uri)
        .map_err(|_error| QueryError::invalid("configured OpenObserve endpoint is invalid"))?
        .with_header(
            Header::text("content-type", "application/json")
                .map_err(|error| QueryError::invalid(error.to_string()))?,
        )
        .with_header(
            Header::text("accept", "application/json")
                .map_err(|error| QueryError::invalid(error.to_string()))?,
        )
        .with_body(body);
    Ok(request)
}

/// Reads `hits` and `total` out of one answer, or classifies the refusal.
pub(crate) fn hits(response: &Response) -> Result<(Vec<Value>, u64), QueryError> {
    if response.status != 200 {
        return Err(QueryError::upstream(describe_failure(response)));
    }
    let body: Value = serde_json::from_slice(&response.body).map_err(|error| {
        QueryError::upstream(format!("the store's answer was not JSON: {error}"))
    })?;
    let rows = match body.get("hits") {
        Some(Value::Array(rows)) => rows.clone(),
        _ => {
            return Err(QueryError::upstream(
                "the store's answer carried no hits array",
            ));
        }
    };
    let total = body
        .get("total")
        .and_then(Value::as_u64)
        .unwrap_or(rows.len() as u64);
    Ok((rows, total))
}

/// The most characters of the store's own refusal that reach the agent.
const MAX_QUOTED_REFUSAL: usize = 1_000;

/// Reads a caller-written statement's answer; the flag says the store left something out.
///
/// The caller can only repair its own SQL from the store's reason, so this quotes it. [`hits`]
/// never does: there the statement is this provider's and the reason would help nobody.
pub(crate) fn searched(response: &Response) -> Result<(Vec<Value>, bool), QueryError> {
    let body = serde_json::from_slice::<Value>(&response.body).unwrap_or(Value::Null);
    if matches!(response.status, 400 | 404 | 500)
        && let Some(reason) = refusal(&body)
    {
        return Err(QueryError::upstream(format!(
            "the store answered {}: {reason}",
            response.status
        )));
    }
    let (rows, _) = hits(response)?;
    Ok((rows, body["is_partial"] == true))
}

fn refusal(body: &Value) -> Option<String> {
    let mut parts: Vec<String> = ["message", "error", "error_detail"]
        .iter()
        .filter_map(|key| body[*key].as_str())
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .collect();
    if let Some(names) = body["suggestions"].as_array() {
        let names: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
        if !names.is_empty() {
            parts.push(format!("the store suggests: {}", names.join(", ")));
        }
    }
    let text = parts
        .join("; ")
        .replace(|letter: char| letter.is_control(), " ");
    (!text.is_empty()).then(|| text.chars().take(MAX_QUOTED_REFUSAL).collect())
}

#[derive(Debug, PartialEq)]
enum StatementRefusal {
    TypeOrFunction,
    AbsentColumn,
    Unclassified,
}

impl StatementRefusal {
    fn classify(bytes: &[u8]) -> Self {
        let Ok(body) = serde_json::from_slice::<Value>(bytes) else {
            return Self::Unclassified;
        };
        let code = body.get("code").and_then(Value::as_u64);
        let message = body.get("message").and_then(Value::as_str).unwrap_or("");
        let detail = body
            .get("error_detail")
            .and_then(Value::as_str)
            .unwrap_or("");
        if code == Some(20004) && message.starts_with("unknown field ") {
            Self::AbsentColumn
        } else if code == Some(20008)
            && (detail.contains("failed to match any signature")
                || detail.contains("No function matches the given name and argument types")
                || (detail.contains("Function '") && detail.contains("DataType:")))
        {
            Self::TypeOrFunction
        } else {
            Self::Unclassified
        }
    }

    fn hint(&self) -> &'static str {
        match self {
            Self::TypeOrFunction => {
                " (the statement was rejected because a function does not accept the column type)"
            }
            Self::AbsentColumn => {
                " (the statement was rejected because a required column is absent from the stream)"
            }
            Self::Unclassified => {
                " (the statement was rejected; the store did not report a recognized failure kind)"
            }
        }
    }
}

/// The upstream's body can repeat configured destinations or generated SQL, so outside
/// [`searched`] only the status and fixed provider-authored hints reach the agent.
fn describe_failure(response: &Response) -> String {
    let hint = match response.status {
        401 | 403 => " (the injected credential was refused; check the OpenObserve user's role)",
        400 => StatementRefusal::classify(&response.body).hint(),
        404 => " (no such organization or stream at that URL)",
        429 => " (the store is rate limiting)",
        _ => "",
    };
    format!("the store answered {}{hint}", response.status)
}

#[cfg(test)]
mod tests {
    use dekopon_otel_query_core::query::{Scope, Signal};
    use dekopon_otel_query_core::window::Window;
    use dekopon_provider_sdk::provider::Response;
    use serde_json::Value;

    use super::{hits, search};

    fn scope() -> Scope {
        Scope {
            url: "http://example.com/openobserve".to_owned(),
            org: "default".to_owned(),
            stream: "dekopon".to_owned(),
            since_seconds: Some(86_400),
            max_output_bytes: 65_536,
            format: dekopon_otel_query_core::query::Format::Json,
        }
    }

    /// The URL, the method, the headers, and the microsecond arithmetic, asserted exactly.
    #[test]
    fn one_search_is_one_post_with_the_window_in_microseconds() {
        let window = Window::ending_at(1_789_000_000_000_000, 3_600);
        let request = search(&scope(), Signal::Traces, "SELECT 1", window, 100).expect("a request");
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.uri,
            "http://example.com/openobserve/api/default/_search?type=traces"
        );
        let body: Value = serde_json::from_slice(&request.body).expect("a JSON body");
        assert_eq!(body["query"]["sql"], "SELECT 1");
        assert_eq!(body["query"]["start_time"], 1_788_996_400_000_000_u64);
        assert_eq!(body["query"]["end_time"], 1_789_000_000_000_000_u64);
        assert_eq!(body["query"]["from"], 0);
        assert_eq!(body["query"]["size"], 100);
    }

    /// The guest never sets `authorization`; the broker injects it where no guest can see it.
    #[test]
    fn the_guest_never_sets_an_authorization_header() {
        let request = search(
            &scope(),
            Signal::Logs,
            "SELECT 1",
            Window::ending_at(1_789_000_000_000_000, 60),
            10,
        )
        .expect("a request");
        let names: Vec<String> = request
            .headers
            .iter()
            .map(|header| header.name.to_ascii_lowercase())
            .collect();
        assert_eq!(names, ["content-type", "accept"]);
        assert!(request.uri.ends_with("type=logs"));
    }

    #[test]
    fn an_empty_answer_is_zero_rows_and_not_an_error() {
        let response = Response {
            status: 200,
            headers: Vec::new(),
            body: br#"{"took":3,"hits":[],"total":0}"#.to_vec(),
        };
        let (rows, total) = hits(&response).expect("an answer");
        assert!(rows.is_empty());
        assert_eq!(total, 0);
    }

    /// A refusal says the status and a fixed hint but never repeats the store's body.
    #[test]
    fn a_refusal_names_the_status_and_the_thing_to_fix() {
        let unauthorized = Response {
            status: 401,
            headers: Vec::new(),
            body: br#"{"code":401,"message":"Unauthorized Access"}"#.to_vec(),
        };
        let error = hits(&unauthorized).expect_err("refused");
        assert_eq!(error.code(), "upstream-failure");
        assert!(error.message().contains("401"), "{error}");
        assert!(error.message().contains("credential"), "{error}");
        assert!(!error.message().contains("Unauthorized Access"), "{error}");

        let bad_sql = Response {
            status: 400,
            headers: Vec::new(),
            body: br#"{"code":400,"message":"sql parser error: Expected an SQL statement"}"#
                .to_vec(),
        };
        let error = hits(&bad_sql).expect_err("refused");
        assert!(error.message().contains("400"), "{error}");
        assert!(!error.message().contains("parser error"), "{error}");
    }

    /// A store error body cannot write to the model's context.
    #[test]
    fn an_upstream_message_is_quoted_to_a_ceiling() {
        let body = serde_json::json!({"message": "x".repeat(10_000)});
        let response = Response {
            status: 400,
            headers: Vec::new(),
            body: serde_json::to_vec(&body).expect("serializes"),
        };
        let error = hits(&response).expect_err("refused");
        assert!(error.message().len() < 512, "{}", error.message().len());
        assert!(!error.message().contains("xxxxxxxx"), "{error}");
    }

    #[test]
    fn a_body_that_is_not_a_search_answer_is_an_upstream_failure() {
        for body in [&b"not json"[..], &b"{\"took\":1}"[..]] {
            let response = Response {
                status: 200,
                headers: Vec::new(),
                body: body.to_vec(),
            };
            assert!(hits(&response).is_err());
        }
    }
}
