use std::fmt;

use serde::{Deserialize, Serialize};

use crate::fit::{DEFAULT_MAX_OUTPUT_BYTES, MAX_OUTPUT_BYTES_CEILING, MIN_OUTPUT_BYTES};
use crate::window::{
    AGGREGATE_WINDOW_SECONDS, MAX_SEARCH_WINDOW_SECONDS, MAX_WINDOW_SECONDS, Window,
};

pub const MAX_LIMIT: u32 = 500;
pub const DEFAULT_LIMIT: u32 = 100;
pub const DEFAULT_ORG: &str = "default";
pub const DEFAULT_STREAM: &str = "dekopon";
// Apply the 50-session cap after validating and deduplicating trace IDs because the store can
// return more hits than requested.
pub const MAX_SESSIONS: u32 = 50;
// 200 quoted ids in `trace_id IN (…)` fit inside a 16 KiB `maxRequestBytes`.
pub const MAX_PERSON_TRACES: u32 = 200;
// The same request-body budget as [`MAX_PERSON_TRACES`].
pub const MAX_CONVERSATION_MESSAGES: u32 = 200;
pub const MAX_CONVERSATION_TURNS: u32 = 1_000;
pub const MAX_GROUPS: u32 = 50;
pub const DEFAULT_GROUPS: u32 = 20;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Signal {
    Traces,
    Logs,
}

impl Signal {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Traces => "traces",
            Self::Logs => "logs",
        }
    }
}

impl fmt::Display for Signal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Json,
    Table,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageGrouping {
    #[default]
    Provider,
    Capability,
}

impl UsageGrouping {
    #[must_use]
    pub fn column(&self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Capability => "capability_id",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Scope {
    pub url: String,
    #[serde(default = "default_org")]
    pub org: String,
    #[serde(default = "default_stream")]
    pub stream: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_seconds: Option<u64>,
    #[serde(default = "default_max_output_bytes")]
    pub max_output_bytes: usize,
    #[serde(default)]
    pub format: Format,
}

fn default_org() -> String {
    DEFAULT_ORG.to_owned()
}

fn default_stream() -> String {
    DEFAULT_STREAM.to_owned()
}

fn default_max_output_bytes() -> usize {
    DEFAULT_MAX_OUTPUT_BYTES
}

impl Scope {
    // Shallow on purpose: the broker decides the destination, and this only catches what would fail
    // confusingly at the store.
    pub fn validate(&mut self) -> Result<(), QueryError> {
        self.url = self.url.trim_end_matches('/').to_owned();
        if !(self.url.starts_with("http://") || self.url.starts_with("https://")) {
            return Err(QueryError::invalid(
                "configured OpenObserve URL must be an http:// or https:// base URL",
            ));
        }
        if self.url.contains(['?', '#', ' ']) {
            return Err(QueryError::invalid(
                "configured OpenObserve URL must have no query string or fragment",
            ));
        }
        for (label, value) in [("org", &self.org), ("stream", &self.stream)] {
            if value.is_empty()
                || !value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            {
                return Err(QueryError::invalid(format!(
                    "configured OpenObserve {label} must contain only letters, digits, underscore, or hyphen"
                )));
            }
        }
        if !(MIN_OUTPUT_BYTES..=MAX_OUTPUT_BYTES_CEILING).contains(&self.max_output_bytes) {
            return Err(QueryError::invalid(format!(
                "--max-output-bytes {} is outside {MIN_OUTPUT_BYTES}..={MAX_OUTPUT_BYTES_CEILING}",
                self.max_output_bytes
            )));
        }
        Ok(())
    }

    #[must_use]
    pub fn window(&self, now_us: u64) -> Window {
        Window::ending_at(
            now_us,
            self.since_seconds.unwrap_or(AGGREGATE_WINDOW_SECONDS),
        )
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SearchQuery {
    #[serde(flatten)]
    pub scope: Scope,
    pub signal: Signal,
    pub sql: String,
    #[serde(default = "default_limit")]
    pub limit: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TraceQuery {
    #[serde(flatten)]
    pub scope: Scope,
    pub trace_id: String,
    #[serde(default = "default_limit")]
    pub limit: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AgentStatsQuery {
    #[serde(flatten)]
    pub scope: Scope,
    // Cedar cannot compare this caller-supplied agent with the broker-stamped `context.agent`, so
    // an `openobserve.agent-stats` grant covers every agent.
    pub agent: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PersonSessionsQuery {
    #[serde(flatten)]
    pub scope: Scope,
    // The principal the broker's decision records name. Cedar cannot compare it against the caller,
    // so a grant lets its holder name any person.
    pub person: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ConversationAnswersQuery {
    #[serde(flatten)]
    pub scope: Scope,
    pub conversation: String,
    #[serde(default)]
    pub thread: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BrokerQuery {
    #[serde(flatten)]
    pub scope: Scope,
    pub view: BrokerView,
    #[serde(default)]
    pub by: UsageGrouping,
    #[serde(default = "default_group_limit")]
    pub limit: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BrokerView {
    Providers,
    Usage,
    Denials,
}

fn default_limit() -> u32 {
    DEFAULT_LIMIT
}

fn default_group_limit() -> u32 {
    DEFAULT_GROUPS
}

#[derive(Clone, Debug, PartialEq)]
pub enum Query {
    Search(SearchQuery),
    Trace(TraceQuery),
    AgentStats(AgentStatsQuery),
    PersonSessions(PersonSessionsQuery),
    ConversationAnswers(ConversationAnswersQuery),
    Broker(BrokerQuery),
}

impl Query {
    #[must_use]
    pub fn scope(&self) -> &Scope {
        match self {
            Self::Search(query) => &query.scope,
            Self::Trace(query) => &query.scope,
            Self::AgentStats(query) => &query.scope,
            Self::PersonSessions(query) => &query.scope,
            Self::ConversationAnswers(query) => &query.scope,
            Self::Broker(query) => &query.scope,
        }
    }

    pub fn validate(&mut self) -> Result<(), QueryError> {
        match self {
            Self::Search(query) => {
                query.scope.validate()?;
                check_window(&query.scope, MAX_SEARCH_WINDOW_SECONDS)?;
                check_limit(query.limit)?;
                query.sql = check_statement(&query.sql)?;
            }
            Self::Trace(query) => {
                query.scope.validate()?;
                check_row_window(&query.scope)?;
                check_limit(query.limit)?;
                check_trace_id(&query.trace_id)?;
            }
            Self::AgentStats(query) => {
                query.scope.validate()?;
                check_fixed_window(&query.scope)?;
                check_agent(&query.agent)?;
            }
            Self::PersonSessions(query) => {
                query.scope.validate()?;
                check_row_window(&query.scope)?;
                check_person(&query.person)?;
            }
            Self::ConversationAnswers(query) => {
                query.scope.validate()?;
                check_row_window(&query.scope)?;
                query.conversation = check_conversation("--conversation", &query.conversation)?;
                if !query.thread.is_empty() {
                    query.thread = check_conversation("--thread", &query.thread)?;
                }
            }
            Self::Broker(query) => {
                query.scope.validate()?;
                match query.view {
                    BrokerView::Providers => check_row_window(&query.scope)?,
                    BrokerView::Usage | BrokerView::Denials => {
                        check_fixed_window(&query.scope)?;
                        check_group_limit(query.limit)?;
                        if query.view == BrokerView::Denials && query.by != UsageGrouping::Provider
                        {
                            return Err(QueryError::invalid("denials cannot select a grouping"));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueryError {
    code: &'static str,
    message: String,
}

pub const INVALID_INPUT: &str = "invalid-input";
pub const UPSTREAM_FAILURE: &str = "upstream-failure";

impl QueryError {
    #[must_use]
    pub fn invalid(message: impl fmt::Display) -> Self {
        Self {
            code: INVALID_INPUT,
            message: message.to_string(),
        }
    }

    #[must_use]
    pub fn upstream(message: impl fmt::Display) -> Self {
        Self {
            code: UPSTREAM_FAILURE,
            message: message.to_string(),
        }
    }

    #[must_use]
    pub fn code(&self) -> &'static str {
        self.code
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for QueryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

fn check_row_window(scope: &Scope) -> Result<(), QueryError> {
    check_window(scope, MAX_WINDOW_SECONDS)
}

fn check_window(scope: &Scope, maximum: u64) -> Result<(), QueryError> {
    if !scope
        .since_seconds
        .is_some_and(|seconds| (1..=maximum).contains(&seconds))
    {
        return Err(QueryError::invalid(format!(
            "sinceSeconds must be between 1 and {maximum} seconds"
        )));
    }
    Ok(())
}

fn check_fixed_window(scope: &Scope) -> Result<(), QueryError> {
    if scope.since_seconds.is_some() {
        return Err(QueryError::invalid(
            "sinceSeconds is not accepted on aggregates",
        ));
    }
    Ok(())
}

fn check_group_limit(limit: u32) -> Result<(), QueryError> {
    if !(1..=MAX_GROUPS).contains(&limit) {
        return Err(QueryError::invalid(
            "aggregate limit must be between 1 and 50",
        ));
    }
    Ok(())
}

fn check_limit(limit: u32) -> Result<(), QueryError> {
    if limit == 0 || limit > MAX_LIMIT {
        return Err(QueryError::invalid(format!(
            "--limit {limit} is outside 1..={MAX_LIMIT}"
        )));
    }
    Ok(())
}

fn check_trace_id(trace_id: &str) -> Result<(), QueryError> {
    if trace_id.len() != 32 || !trace_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(QueryError::invalid(format!(
            "trace id {trace_id}: expected 32 hexadecimal characters"
        )));
    }
    Ok(())
}

fn check_agent(agent: &str) -> Result<(), QueryError> {
    if agent.is_empty()
        || agent.len() > 128
        || !agent
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(QueryError::invalid(format!(
            "--agent {agent}: expected an agent id of letters, digits, hyphen, or underscore"
        )));
    }
    Ok(())
}

// A name outside dekopon's own alphabet can never match a record, and an empty list would hide the
// mistake.
fn check_person(person: &str) -> Result<(), QueryError> {
    if person.is_empty()
        || person.len() > 128
        || !person.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-' | b'_')
        })
    {
        return Err(QueryError::invalid(
            "--person: expected the broker's principal for them, in lowercase letters, digits, dot, hyphen, or underscore",
        ));
    }
    Ok(())
}

pub const MAX_CONVERSATION_ID: usize = 256;

// Dekopon records ids in lowercase while some chat clients show capitals, which would match nothing
// and read as an empty conversation. Without quotes or backslash an id cannot end its SQL literal.
fn check_conversation(flag: &str, id: &str) -> Result<String, QueryError> {
    if id.is_empty()
        || id.len() > MAX_CONVERSATION_ID
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'\'' | b'"' | b'\\'))
    {
        return Err(QueryError::invalid(format!(
            "{flag}: expected the recorded id, 1 to {MAX_CONVERSATION_ID} printable ASCII characters without spaces, quotes, or backslashes"
        )));
    }
    Ok(id.to_ascii_lowercase())
}

// Not a parser on purpose: it stops a second statement and anything that is not a read, and the
// store refuses the rest.
pub fn check_statement(sql: &str) -> Result<String, QueryError> {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return Err(QueryError::invalid(
            "the statement is empty; send one SELECT or WITH query",
        ));
    }
    if trimmed.len() > 8 * 1024 {
        return Err(QueryError::invalid(format!(
            "the statement is {} bytes; shorten it to at most 8192",
            trimmed.len()
        )));
    }
    if trimmed.contains(';') {
        return Err(QueryError::invalid(
            "one statement only: `;` is refused anywhere but at the end, even in a string; run each \
             query in its own call, and match a literal `;` with LIKE and `_`",
        ));
    }
    let head = trimmed
        .split(|letter: char| !letter.is_ascii_alphanumeric() && letter != '_')
        .next()
        .unwrap_or_default();
    if !head.eq_ignore_ascii_case("SELECT") && !head.eq_ignore_ascii_case("WITH") {
        return Err(QueryError::invalid(
            "this command only reads: start the statement with SELECT or WITH, with no comment before it",
        ));
    }
    Ok(trimmed.to_owned())
}

#[must_use]
pub fn quote_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

#[cfg(test)]
mod tests {
    use super::{
        BrokerQuery, BrokerView, Format, Query, QueryError, Scope, SearchQuery, Signal, TraceQuery,
        UsageGrouping, check_statement, quote_literal,
    };
    use crate::fit::DEFAULT_MAX_OUTPUT_BYTES;

    fn scope() -> Scope {
        Scope {
            url: "http://example.com/openobserve".to_owned(),
            org: "default".to_owned(),
            stream: "dekopon".to_owned(),
            since_seconds: Some(86_400),
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            format: Format::default(),
        }
    }

    #[test]
    fn the_wire_shape_is_camel_case_and_closed() {
        let query = SearchQuery {
            scope: scope(),
            signal: Signal::Traces,
            sql: "SELECT 1".to_owned(),
            limit: 10,
        };
        let json = serde_json::to_value(&query).expect("serializes");
        for key in [
            "url",
            "org",
            "stream",
            "sinceSeconds",
            "maxOutputBytes",
            "format",
            "signal",
            "sql",
            "limit",
        ] {
            assert!(json.get(key).is_some(), "{key} is missing from {json}");
        }
        for key in json.as_object().expect("an object").keys() {
            assert!(!key.contains('_'), "{key} is snake_case");
        }
        let round_tripped: SearchQuery = serde_json::from_value(json).expect("round trips");
        assert_eq!(round_tripped, query);

        let mut extra = serde_json::to_value(&query).expect("serializes");
        extra["bogus"] = serde_json::json!(1);
        assert!(
            serde_json::from_value::<SearchQuery>(extra).is_err(),
            "unknown fields are refused"
        );
    }

    #[test]
    fn the_optional_fields_default_to_the_documented_values() {
        let query: SearchQuery = serde_json::from_value(serde_json::json!({
            "url": "http://example.com/openobserve",
            "sinceSeconds": 3_600,
            "signal": "logs",
            "sql": "SELECT 1"
        }))
        .expect("the short form parses");
        assert_eq!(query.scope.org, "default");
        assert_eq!(query.scope.stream, "dekopon");
        assert_eq!(query.scope.max_output_bytes, DEFAULT_MAX_OUTPUT_BYTES);
        assert_eq!(
            query.scope.format,
            Format::Json,
            "JSON is the pipeable default"
        );
        assert_eq!(query.limit, 100);
    }

    #[test]
    fn one_read_only_statement_is_the_whole_sql_policy() {
        assert_eq!(
            check_statement("  SELECT * FROM \"dekopon\" ; ").expect("accepted"),
            "SELECT * FROM \"dekopon\""
        );
        assert_eq!(
            check_statement("with t as (select 1) select * from t").expect("accepted"),
            "with t as (select 1) select * from t"
        );
        check_statement("SELECT* FROM x").expect("a keyword ends at punctuation");
        for refused in [
            "",
            "   ",
            "SELECTED",
            "-- why\nSELECT 1",
            "DELETE FROM \"dekopon\"",
            "DROP TABLE x",
            "SELECT 1; SELECT 2",
            "INSERT INTO x VALUES (1)",
            "UPDATE x SET y = 1",
        ] {
            assert!(check_statement(refused).is_err(), "{refused} was accepted");
        }
        assert!(check_statement(&"SELECT ".repeat(2_000)).is_err());
    }

    #[test]
    fn the_url_the_org_and_the_stream_are_normalized_or_refused() {
        let mut good = scope();
        good.url = "https://example.com/openobserve/".to_owned();
        good.validate().expect("a trailing slash is trimmed");
        assert_eq!(good.url, "https://example.com/openobserve");

        for url in [
            "example.com/openobserve",
            "ftp://example.com",
            "http://example.com/openobserve?type=traces",
            "http://example.com/open observe",
        ] {
            let mut scope = scope();
            scope.url = url.to_owned();
            assert!(scope.validate().is_err(), "{url} was accepted");
        }
        for stream in ["", "dekopon\"; DROP", "deko pon", "deko.pon"] {
            let mut scope = scope();
            scope.stream = stream.to_owned();
            assert!(scope.validate().is_err(), "{stream} was accepted");
        }
    }

    #[test]
    fn limits_trace_ids_and_agent_ids_are_bounded() {
        let mut query = Query::Trace(TraceQuery {
            scope: scope(),
            trace_id: "0af7651916cd43dd8448eb211c80319c".to_owned(),
            limit: 500,
        });
        query.validate().expect("a well-formed trace query");

        for (trace_id, limit) in [
            ("0af7651916cd43dd8448eb211c80319", 500_u32),
            ("0af7651916cd43dd8448eb211c80319cz", 500),
            ("0af7651916cd43dd8448eb211c80319c", 501),
            ("0af7651916cd43dd8448eb211c80319c", 0),
        ] {
            let mut query = Query::Trace(TraceQuery {
                scope: scope(),
                trace_id: trace_id.to_owned(),
                limit,
            });
            assert!(query.validate().is_err(), "{trace_id}/{limit} was accepted");
        }
    }

    #[test]
    fn a_single_quote_in_a_literal_is_doubled() {
        assert_eq!(quote_literal("review'er"), "'review''er'");
        assert_eq!(quote_literal("reviewer"), "'reviewer'");
    }

    #[test]
    fn the_broker_view_and_grouping_round_trip_through_the_wire() {
        let query = BrokerQuery {
            scope: scope(),
            view: BrokerView::Usage,
            by: UsageGrouping::Capability,
            limit: 50,
        };
        let json = serde_json::to_value(&query).expect("serializes");
        assert_eq!(json["view"], "usage");
        assert_eq!(json["by"], "capability");
        assert_eq!(
            serde_json::from_value::<BrokerQuery>(json).expect("round trips"),
            query
        );
        assert_eq!(UsageGrouping::Capability.column(), "capability_id");
        assert_eq!(UsageGrouping::default().column(), "provider");
    }

    #[test]
    fn the_error_classification_survives_display() {
        let error = QueryError::invalid("nope");
        assert_eq!(error.code(), "invalid-input");
        assert_eq!(error.to_string(), "invalid-input: nope");
        assert_eq!(QueryError::upstream("nope").code(), "upstream-failure");
    }
}
