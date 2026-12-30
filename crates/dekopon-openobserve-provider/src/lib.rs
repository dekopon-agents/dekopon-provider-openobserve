//! Read-only OpenObserve telemetry through the typed Dekopon provider SDK.
use std::fmt;
use std::io::Write;

use dekopon_otel_query_core::grammar::Commands;
use dekopon_otel_query_core::query::{
    AgentStatsQuery, BrokerQuery, BrokerView, ConversationAnswersQuery, PersonSessionsQuery, Query,
    QueryError, SearchQuery, Signal, TraceQuery,
};
use dekopon_provider_sdk::provider::endpoint::Base;
use dekopon_provider_sdk::provider::{
    Capability, Clock, Code, Failure, Http, HttpError, Proposal, Provider, Request, Response,
    Settings, Stdout, Usage,
};
use dekopon_provider_sdk::schemars::{JsonSchema, Schema, SchemaGenerator};
use dekopon_provider_sdk::{EffectKind, RiskLevel};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod backend;
mod manifest;
mod wire;

/// The OpenObserve provider.
pub struct OpenObserveProvider;
/// One projected trace read.
pub struct Trace;
/// One fixed-window agent aggregate.
pub struct AgentStats;
/// One person's finished sessions.
pub struct PersonSessions;
/// One conversation's final answers and tool calls.
pub struct ConversationAnswers;
/// One caller-written SQL query.
pub struct Search;
/// One broker boot and provider row read.
pub struct BrokerProviders;
/// One fixed-window broker aggregate.
pub struct BrokerUsage;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
/// Owner-only connection parameters, loaded after authorization.
pub struct OwnerSettings {
    base_url: Base,
    org: String,
    stream: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
/// A projected trace, without caller-controlled destination or SQL.
pub struct TraceInput {
    trace_id: String,
    since_seconds: u64,
    #[serde(default = "default_limit")]
    limit: u32,
    #[serde(default)]
    format: dekopon_otel_query_core::query::Format,
    #[serde(default = "default_output")]
    max_output_bytes: usize,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
/// One agent, over an immutable five-minute window.
pub struct AgentInput {
    agent: String,
    #[serde(default)]
    format: dekopon_otel_query_core::query::Format,
    #[serde(default = "default_output")]
    max_output_bytes: usize,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
/// One person, and how long ago their sessions may have ended.
pub struct PersonSessionsInput {
    person: String,
    since_seconds: u64,
    #[serde(default)]
    format: dekopon_otel_query_core::query::Format,
    #[serde(default = "default_output")]
    max_output_bytes: usize,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
/// One conversation, and how long ago its messages may have been finished.
pub struct ConversationAnswersInput {
    conversation: String,
    #[serde(default)]
    thread: String,
    since_seconds: u64,
    #[serde(default)]
    format: dekopon_otel_query_core::query::Format,
    #[serde(default = "default_output")]
    max_output_bytes: usize,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
/// The caller's own SQL, without a caller-controlled destination.
pub struct SearchInput {
    sql: String,
    #[serde(default = "default_signal")]
    signal: Signal,
    since_seconds: u64,
    #[serde(default = "default_limit")]
    limit: u32,
    #[serde(default)]
    format: dekopon_otel_query_core::query::Format,
    #[serde(default = "default_output")]
    max_output_bytes: usize,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
/// Provider rows, bounded to 24 hours.
pub struct ProvidersInput {
    since_seconds: u64,
    view: BrokerView,
    #[serde(default)]
    format: dekopon_otel_query_core::query::Format,
    #[serde(default = "default_output")]
    max_output_bytes: usize,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
/// Usage or denials in a fixed five-minute slice.
pub struct UsageInput {
    view: BrokerView,
    #[serde(default)]
    by: dekopon_otel_query_core::query::UsageGrouping,
    #[serde(default = "default_groups")]
    limit: u32,
    #[serde(default)]
    format: dekopon_otel_query_core::query::Format,
    #[serde(default = "default_output")]
    max_output_bytes: usize,
}
fn default_signal() -> Signal {
    Signal::Traces
}
fn default_limit() -> u32 {
    100
}
fn default_groups() -> u32 {
    20
}
fn default_output() -> usize {
    65_536
}

// Schema and deserializer are kept together: both are closed and validate the same wire keys.
macro_rules! schema {
    ($input:ty, $name:literal, $value:expr) => {
        impl JsonSchema for $input {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                $name.into()
            }
            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                serde_json::from_value($value).expect("static closed input schema")
            }
        }
    };
}
schema!(TraceInput, "TraceInput", manifest::trace_schema());
schema!(AgentInput, "AgentInput", manifest::agent_stats_schema());
schema!(
    PersonSessionsInput,
    "PersonSessionsInput",
    manifest::person_sessions_schema()
);
schema!(
    ConversationAnswersInput,
    "ConversationAnswersInput",
    manifest::conversation_answers_schema()
);
schema!(SearchInput, "SearchInput", manifest::search_schema());
schema!(
    ProvidersInput,
    "ProvidersInput",
    manifest::broker_schema(&["providers"], false)
);
schema!(
    UsageInput,
    "UsageInput",
    manifest::broker_schema(&["usage", "denials"], true)
);

impl Provider for OpenObserveProvider {
    const ID: &'static str = "openobserve";
    const COMMAND_WORDS: &'static [&'static str] = &["openobserve"];
    const DESCRIPTION: &'static str = "Reads configured OpenObserve telemetry with bounded queries";
    type Args = Commands;
    type Capabilities = (
        Trace,
        AgentStats,
        PersonSessions,
        ConversationAnswers,
        BrokerProviders,
        BrokerUsage,
        Search,
    );
    fn propose(args: Self::Args, _stdin_piped: bool) -> Result<Proposal<Self>, Usage> {
        let (name, input) =
            dekopon_otel_query_core::grammar::proposal(args.action).map_err(Usage::new)?;
        match name {
            "trace" => typed::<TraceInput, Trace>(input),
            "agent-stats" => typed::<AgentInput, AgentStats>(input),
            "person-sessions" => typed::<PersonSessionsInput, PersonSessions>(input),
            "conversation-answers" => typed::<ConversationAnswersInput, ConversationAnswers>(input),
            "search" => typed::<SearchInput, Search>(input),
            "broker-providers" => typed::<ProvidersInput, BrokerProviders>(input),
            "broker-usage" => typed::<UsageInput, BrokerUsage>(input),
            _ => Err(Usage::new("unknown action")),
        }
    }
}
fn typed<I, C>(input: Value) -> Result<Proposal<OpenObserveProvider>, Usage>
where
    C: Capability<Provider = OpenObserveProvider, Input = I>,
    I: serde::de::DeserializeOwned + Serialize + JsonSchema,
{
    let input = serde_json::from_value(input).map_err(|_| Usage::new("invalid command input"))?;
    Ok(Proposal::to::<C>(input))
}

/// Sanitized provider failure; no owner setting is displayed, and only `search` quotes the store.
#[derive(Debug)]
pub struct ProviderError {
    code: &'static str,
    message: String,
}
impl ProviderError {
    fn for_capability(mut self, name: &str) -> Self {
        if name == "agent-stats" {
            self.message = format!(
                "openobserve.agent-stats (openobserve stats): {}",
                self.message
            );
        }
        self
    }
}
impl From<QueryError> for ProviderError {
    fn from(error: QueryError) -> Self {
        Self {
            code: error.code(),
            message: error.message().to_owned(),
        }
    }
}
impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl Failure for ProviderError {
    fn code(&self) -> Code {
        match self.code {
            "invalid-input" => Code::INVALID_INPUT,
            "upstream-failure" => Code::new("upstream-failure"),
            _ => Code::new("output-closed"),
        }
    }
}
fn emit(value: Value, out: &mut Stdout) -> Result<(), ProviderError> {
    let bytes = match value {
        Value::String(text) => text.into_bytes(),
        value => serde_json::to_vec(&value).map_err(|_| ProviderError {
            code: "output-closed",
            message: "could not serialize output".into(),
        })?,
    };
    out.write_all(&bytes)
        .and_then(|()| {
            if bytes.ends_with(b"\n") {
                Ok(())
            } else {
                out.write_all(b"\n")
            }
        })
        .map_err(|_| ProviderError {
            code: "output-closed",
            message: "stdout's reader has gone".into(),
        })
}
fn invoke_with<F>(
    name: &str,
    input: Value,
    settings: &OwnerSettings,
    now_us: u64,
    send: F,
) -> Result<Value, ProviderError>
where
    F: FnMut(Request) -> Result<Response, HttpError>,
{
    invoke_query(name, input, settings, now_us, send).map_err(|error| error.for_capability(name))
}

fn invoke_query<F>(
    name: &str,
    input: Value,
    settings: &OwnerSettings,
    now_us: u64,
    send: F,
) -> Result<Value, ProviderError>
where
    F: FnMut(Request) -> Result<Response, HttpError>,
{
    let mut input = input
        .as_object()
        .cloned()
        .ok_or_else(|| QueryError::invalid("expected an input object"))?;
    input.insert("url".into(), json!(settings.base_url.as_str()));
    input.insert("org".into(), json!(settings.org));
    input.insert("stream".into(), json!(settings.stream));
    let value = Value::Object(input);
    let invalid = |_error: serde_json::Error| {
        QueryError::invalid("input does not match the closed query schema")
    };
    let mut query = match name {
        "trace" => Query::Trace(serde_json::from_value::<TraceQuery>(value).map_err(invalid)?),
        "agent-stats" => {
            Query::AgentStats(serde_json::from_value::<AgentStatsQuery>(value).map_err(invalid)?)
        }
        "person-sessions" => Query::PersonSessions(
            serde_json::from_value::<PersonSessionsQuery>(value).map_err(invalid)?,
        ),
        "conversation-answers" => Query::ConversationAnswers(
            serde_json::from_value::<ConversationAnswersQuery>(value).map_err(invalid)?,
        ),
        "search" => Query::Search(serde_json::from_value::<SearchQuery>(value).map_err(invalid)?),
        "broker-providers" | "broker-usage" => {
            let query: BrokerQuery = serde_json::from_value(value).map_err(invalid)?;
            if (name == "broker-providers") != (query.view == BrokerView::Providers) {
                return Err(
                    QueryError::invalid("broker capability does not authorize this view").into(),
                );
            }
            Query::Broker(query)
        }
        _ => return Err(QueryError::invalid("unknown capability").into()),
    };
    query.validate()?;
    let format = query.scope().format;
    let max_bytes = query.scope().max_output_bytes;
    let answer = dekopon_otel_query_core::run(&backend::OpenObserve::at(now_us), &query, send)?;
    Ok(dekopon_otel_query_core::output::format(
        answer, format, max_bytes,
    ))
}
macro_rules! capability {
    ($ty:ty, $name:literal, $description:literal, $risk:ident, $input:ty) => {
        impl Capability for $ty {
            type Provider = OpenObserveProvider;
            const NAME: &'static str = $name;
            const DESCRIPTION: &'static str = $description;
            const EFFECT: EffectKind = EffectKind::ReadOnly;
            const RISK: RiskLevel = RiskLevel::$risk;
            type Input = $input;
            type Needs = (Http, Clock, Settings<OwnerSettings>);
            type Error = ProviderError;
            fn run(
                input: Self::Input,
                (http, clock, settings): Self::Needs,
                out: &mut Stdout,
            ) -> Result<(), Self::Error> {
                // The broker clock is consulted exactly once, after authorization and settings load.
                let now_us = clock.now_unix_millis().saturating_mul(1_000);
                let value = serde_json::to_value(input)
                    .map_err(|_| QueryError::invalid("invalid input"))?;
                emit(
                    invoke_with($name, value, &settings.into_inner(), now_us, |request| {
                        http.send(request)
                    })?,
                    out,
                )
                .map_err(|error| error.for_capability($name))
            }
        }
    };
}
capability!(
    Trace,
    "trace",
    "Projected trace spans without conversation events",
    Low,
    TraceInput
);
capability!(
    AgentStats,
    "agent-stats",
    "One agent's fixed five-minute sessions, turns, and decisions",
    Low,
    AgentInput
);
capability!(
    PersonSessions,
    "person-sessions",
    "One named person's finished sessions within 24 hours, without conversation text",
    Low,
    PersonSessionsInput
);
capability!(
    ConversationAnswers,
    "conversation-answers",
    "Final answers and tool calls of one named conversation within 24 hours, without prompts or tool output",
    Medium,
    ConversationAnswersInput
);
capability!(
    BrokerProviders,
    "broker-providers",
    "Broker boot and loaded providers within 24 hours",
    Low,
    ProvidersInput
);
capability!(
    BrokerUsage,
    "broker-usage",
    "Five-minute broker usage or denials without per-actor groups",
    Low,
    UsageInput
);
capability!(
    Search,
    "search",
    "The caller's own SQL over any trace or log stream within 7 days, conversation text included",
    Medium,
    SearchInput
);

#[cfg(target_arch = "wasm32")]
mod export {
    dekopon_provider_sdk::export!(super::OpenObserveProvider);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn settings() -> OwnerSettings {
        OwnerSettings {
            base_url: Base::parse("https://example.com/openobserve").unwrap(),
            org: "default".into(),
            stream: "dekopon".into(),
        }
    }
    const NOW: u64 = 1_789_084_800_000_000;

    #[test]
    fn native_stdio_emits_one_terminal_newline_for_json_and_table() {
        use dekopon_provider_sdk::provider::{
            NativeStdio, Port, StreamedRequest, StreamedResponse, invoke_native, with_port,
        };
        use std::cell::RefCell;
        use std::io::{self, Write};
        use std::rc::Rc;

        struct FixturePort;
        impl Port for FixturePort {
            fn now_unix_millis(&mut self) -> u64 {
                NOW / 1_000
            }
            fn now_nanos(&mut self) -> u64 {
                unreachable!("no monotonic clock")
            }
            fn fill_random(&mut self, _: &mut [u8]) {
                unreachable!("no entropy")
            }
            fn settings(&mut self) -> Option<String> {
                Some(
                    r#"{"baseUrl":"https://example.com/openobserve","org":"default","stream":"dekopon"}"#
                        .to_owned(),
                )
            }
            fn send(&mut self, _: Request) -> Result<Response, HttpError> {
                Ok(Response {
                    status: 200,
                    headers: vec![],
                    body: br#"{"hits":[],"total":0}"#.to_vec(),
                })
            }
            fn stream(&mut self, _: StreamedRequest<'_>) -> Result<StreamedResponse, HttpError> {
                unreachable!("buffered HTTP only")
            }
        }
        struct Buffer(Rc<RefCell<Vec<u8>>>);
        impl Write for Buffer {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        for format in ["json", "table"] {
            let captured = Rc::new(RefCell::new(Vec::new()));
            let input = json!({"traceId":"0af7651916cd43dd8448eb211c80319c", "sinceSeconds":300, "format":format});
            let exit = with_port(FixturePort, || {
                invoke_native::<OpenObserveProvider>(
                    "openobserve.trace",
                    &input.to_string(),
                    NativeStdio {
                        stdin: None,
                        stdout: Box::new(Buffer(Rc::clone(&captured))),
                    },
                )
            });
            assert_eq!(exit.status, 0, "{}", exit.stderr);
            assert!(exit.stderr.is_empty());
            let bytes = captured.borrow();
            assert!(bytes.ends_with(b"\n"), "{format}");
            assert!(!bytes.ends_with(b"\n\n"), "{format}: {bytes:?}");
            let (value, _) = capture("trace", input, &[r#"{"hits":[],"total":0}"#]);
            let expected = match value.expect("answer") {
                Value::String(text) => text.into_bytes(),
                value => serde_json::to_vec(&value).unwrap(),
            };
            let mut expected = expected;
            if !expected.ends_with(b"\n") {
                expected.push(b'\n');
            }
            assert_eq!(*bytes, expected, "{format} exact emitted bytes");
        }
    }
    fn response(body: &str) -> Response {
        Response {
            status: 200,
            headers: vec![],
            body: body.as_bytes().to_vec(),
        }
    }
    fn capture(
        name: &str,
        input: Value,
        answers: &[&str],
    ) -> (Result<Value, ProviderError>, Vec<Value>) {
        let mut bodies = vec![];
        let mut index = 0;
        let result = invoke_with(name, input, &settings(), NOW, |request| {
            bodies.push(serde_json::from_slice(&request.body).expect("JSON request"));
            let answer = answers[index];
            index += 1;
            Ok(response(answer))
        });
        (result, bodies)
    }

    fn help_text(argv: &[&str]) -> String {
        use dekopon_provider_sdk::{CommandRunOutcome, provider};
        let args = argv.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let CommandRunOutcome::Rendered {
            stdout,
            stderr,
            status,
        } = provider::command::<OpenObserveProvider>(&args, false)
        else {
            panic!("help must render for {argv:?}");
        };
        assert_eq!(status, 0, "{stderr}");
        assert!(stderr.is_empty());
        stdout
    }

    #[test]
    fn overview_describes_eight_reads_before_the_help_cutoff() {
        let text = help_text(&["--help"]);
        assert!(text.len() < 2048, "{} bytes", text.len());
        for (command, detail) in [
            ("openobserve stats", "sessions, turns and decisions"),
            ("openobserve sessions", "finished sessions"),
            ("openobserve answers", "answers and tool calls"),
            ("openobserve trace", "spans"),
            ("openobserve search", "Your own SQL"),
            ("openobserve providers", "loaded"),
            ("openobserve usage", "calls"),
            ("openobserve denials", "reason"),
        ] {
            assert!(
                text.lines()
                    .any(|line| line.trim_start().starts_with(command) && line.contains(detail)),
                "{command}: {text}"
            );
        }
    }

    #[test]
    fn action_help_uses_the_documented_command_words() {
        for (action, expected) in [
            ("trace", "Usage: openobserve trace"),
            ("stats", "Usage: openobserve stats"),
            ("sessions", "Usage: openobserve sessions"),
            ("answers", "Usage: openobserve answers"),
            ("search", "Usage: openobserve search"),
            ("providers", "Usage: openobserve providers"),
            ("usage", "Usage: openobserve usage"),
            ("denials", "Usage: openobserve denials"),
        ] {
            for help in ["-h", "--help"] {
                let stdout = help_text(&[action, help]);
                assert!(stdout.contains(expected), "{action}: {stdout}");
                if action == "sessions" && help == "--help" {
                    let text = stdout.split_whitespace().collect::<Vec<_>>().join(" ");
                    assert!(
                        text.contains("a session that asked the broker for nothing is not listed"),
                        "{stdout}"
                    );
                }
                if action == "answers" && help == "--help" {
                    let text = stdout.split_whitespace().collect::<Vec<_>>().join(" ");
                    for said in [
                        "A channel id alone does not return its threads.",
                        "so name the thread too",
                    ] {
                        assert!(text.contains(said), "{stdout}");
                    }
                }
                if action == "stats" {
                    assert!(stdout.contains("openobserve.agent-stats"), "{stdout}");
                }
            }
        }
    }

    fn search_with(status: u16, body: &str, mut input: Value) -> Result<Value, ProviderError> {
        input["sinceSeconds"] = json!(3600);
        input["signal"] = json!("traces");
        invoke_with("search", input, &settings(), NOW, |_| {
            Ok(Response {
                status,
                ..response(body)
            })
        })
    }

    #[test]
    fn a_search_sends_the_callers_sql_to_the_chosen_signal_in_one_request() {
        use dekopon_provider_sdk::{CommandRunOutcome, provider};
        let sql = r#"SELECT body FROM "other" LIMIT 5"#;
        let argv = [
            "search", "--type", "logs", "--since", "7d", "--limit", "20", sql,
        ]
        .map(str::to_owned);
        let CommandRunOutcome::Proposed {
            capability, input, ..
        } = provider::command::<OpenObserveProvider>(&argv, false)
        else {
            panic!("expected a proposal");
        };
        assert_eq!(capability.as_str(), "openobserve.search");
        let mut sent = vec![];
        invoke_with("search", input, &settings(), NOW, |request| {
            sent.push(request);
            Ok(response(r#"{"hits":[],"total":0}"#))
        })
        .expect("an answer");
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0].uri,
            "https://example.com/openobserve/api/default/_search?type=logs"
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&sent[0].body).unwrap()["query"],
            json!({"sql":sql,"start_time":NOW-604_800_000_000,"end_time":NOW,"from":0,"size":21})
        );
    }

    #[test]
    fn a_search_says_truncated_when_rows_were_left_out() {
        let body = r#"{"hits":[{"n":1},{"n":2},{"n":3}],"total":3}"#;
        let read = |body, limit| search_with(200, body, json!({"sql":"SELECT 1","limit":limit}));
        let whole = read(body, 3).unwrap();
        assert_eq!(whole["truncated"], false);
        let cut = read(body, 2).unwrap();
        assert_eq!(
            (&cut["returned"], &cut["truncated"]),
            (&json!(2), &json!(true))
        );
        let partial = read(r#"{"hits":[{"n":1}],"total":1,"is_partial":true}"#, 3).unwrap();
        assert_eq!(partial["truncated"], true);

        let wide = json!({"hits":[{"events":"x".repeat(4096)}],"total":1}).to_string();
        let error = search_with(200, &wide, json!({"sql":"SELECT 1","maxOutputBytes":1024}))
            .expect_err("no row fits");
        assert!(error.message.contains("select fewer columns"), "{error}");
    }

    #[test]
    fn a_refused_search_quotes_a_bounded_reason_and_the_other_reads_do_not() {
        for (body, reason) in [
            (
                include_str!("../tests/fixtures/search-400-absent-column.json"),
                "unknown field 'usage_nonexistent_tokens'; the store suggests: usage_total_tokens",
            ),
            (
                include_str!("../tests/fixtures/search-400-sql-error.json"),
                "Expected an SQL statement, found: audit",
            ),
            (
                include_str!("../tests/fixtures/search-400-type-error.json"),
                "failed to match any signature",
            ),
        ] {
            let error = search_with(400, body, json!({"sql":"SELECT 1"})).expect_err("refused");
            assert_eq!(error.code, "upstream-failure");
            assert!(error.message.contains(reason), "{error}");
            let fixed = invoke_with(
                "trace",
                json!({"traceId":"0af7651916cd43dd8448eb211c80319c","sinceSeconds":300}),
                &settings(),
                NOW,
                |_| {
                    Ok(Response {
                        status: 400,
                        ..response(body)
                    })
                },
            )
            .expect_err("refused");
            assert!(!fixed.message.contains(reason), "{fixed}");
        }
        let long = json!({"message": format!("line\n{}", "é".repeat(5_000))}).to_string();
        let error = search_with(400, &long, json!({"sql":"SELECT 1"})).expect_err("refused");
        assert!(error.message.chars().count() < 1_100);
        assert!(!error.message.contains('\n'));
        for (status, body) in [
            (400, "<html>proxy</html>"),
            (401, r#"{"message":"secret"}"#),
        ] {
            let error = search_with(status, body, json!({"sql":"SELECT 1"})).expect_err("refused");
            assert!(error.message.contains(&status.to_string()), "{error}");
            assert!(!error.message.contains("proxy") && !error.message.contains("secret"));
        }
    }

    #[test]
    fn search_help_teaches_the_columns_and_two_worked_examples() {
        let text = help_text(&["search", "--help"]);
        for said in [
            r#"'SELECT * FROM "dekopon" LIMIT 1'"#,
            "Slowest spans by name",
            "One trace's spans in order",
            "At most 500 rows",
        ] {
            assert!(text.contains(said), "{said}: {text}");
        }
    }

    #[test]
    fn openobserve_reads_propose_the_existing_capabilities_and_inputs() {
        use dekopon_provider_sdk::{CommandRunOutcome, provider};
        for (command, id, expected) in [
            (
                "openobserve stats --agent reviewer",
                "openobserve.agent-stats",
                json!({"agent":"reviewer","format":"json","maxOutputBytes":65536}),
            ),
            (
                "openobserve sessions --person operator --since 1h",
                "openobserve.person-sessions",
                json!({
                    "person":"operator", "sinceSeconds":3600, "format":"json", "maxOutputBytes":65536
                }),
            ),
            (
                "openobserve answers --conversation room --thread topic --since 1h",
                "openobserve.conversation-answers",
                json!({
                    "conversation":"room", "thread":"topic", "sinceSeconds":3600,
                    "format":"json", "maxOutputBytes":65536
                }),
            ),
            (
                "openobserve providers --since 1d",
                "openobserve.broker-providers",
                json!({
                    "view":"providers", "sinceSeconds":86400, "format":"json",
                    "maxOutputBytes":65536
                }),
            ),
            (
                "openobserve usage --by capability",
                "openobserve.broker-usage",
                json!({
                    "view":"usage", "by":"capability", "limit":20, "format":"json",
                    "maxOutputBytes":65536
                }),
            ),
            (
                "openobserve denials",
                "openobserve.broker-usage",
                json!({
                    "view":"denials", "by":"provider", "limit":20, "format":"json",
                    "maxOutputBytes":65536
                }),
            ),
        ] {
            let (word, args) = command.split_once(' ').unwrap();
            assert_eq!(OpenObserveProvider::COMMAND_WORDS, [word]);
            let argv = args
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let CommandRunOutcome::Proposed {
                capability, input, ..
            } = provider::command::<OpenObserveProvider>(&argv, false)
            else {
                panic!("expected proposal for {command}");
            };
            assert_eq!(capability.as_str(), id);
            assert_eq!(input, expected);
        }
    }

    #[test]
    fn cli_proposals_follow_the_same_closed_body_path_as_direct_invocation() {
        use dekopon_provider_sdk::{CommandRunOutcome, provider};
        let empty = r#"{"hits":[],"total":0}"#;
        for (argv, expected_capability, expected_size, expected_seconds) in [
            (
                vec![
                    "trace",
                    "--since",
                    "24h",
                    "0af7651916cd43dd8448eb211c80319c",
                ],
                "openobserve.trace",
                101,
                86400,
            ),
            (
                vec!["stats", "--agent", "reviewer"],
                "openobserve.agent-stats",
                50,
                300,
            ),
            (
                vec!["sessions", "--person", "alice", "--since", "24h"],
                "openobserve.person-sessions",
                201,
                // Six hours before the lookback, to find a session that straddles its start.
                108_000,
            ),
            (
                // A group's id may be a negative number.
                vec!["answers", "--conversation", "-100200", "--since", "24h"],
                "openobserve.conversation-answers",
                201,
                108_000,
            ),
            (
                vec!["providers", "--since", "24h"],
                "openobserve.broker-providers",
                2,
                86400,
            ),
            (
                vec!["usage", "--by", "capability"],
                "openobserve.broker-usage",
                21,
                300,
            ),
            (vec!["denials"], "openobserve.broker-usage", 21, 300),
        ] {
            let argv = argv.into_iter().map(str::to_owned).collect::<Vec<_>>();
            let CommandRunOutcome::Proposed {
                capability, input, ..
            } = provider::command::<OpenObserveProvider>(&argv, false)
            else {
                panic!("expected proposal for {argv:?}");
            };
            assert_eq!(capability.as_str(), expected_capability);
            let name = capability.as_str().strip_prefix("openobserve.").unwrap();
            let (_, bodies) = capture(name, input, &[empty, empty]);
            assert!(!bodies.is_empty());
            assert_eq!(bodies[0]["query"]["size"], expected_size);
            assert_eq!(bodies[0]["query"]["end_time"], NOW);
            assert_eq!(
                bodies[0]["query"]["start_time"],
                NOW - expected_seconds * 1_000_000
            );
        }
        for argv in [
            vec!["sessions", "--person", "alice"],
            vec!["sessions", "--since", "1h"],
            vec!["sessions", "--person", "alice", "--since", "86401s"],
            vec!["answers", "--since", "1h"],
            vec!["answers", "--thread", "1700000000.000100", "--since", "1h"],
            vec!["answers", "--conversation", "c0example"],
            vec![
                "answers",
                "--conversation",
                "c0example",
                "--since",
                "86401s",
            ],
            vec!["stats", "--since", "1h", "--agent", "reviewer"],
            vec!["usage", "--by", "agent"],
            vec!["providers", "--since", "86401s"],
        ] {
            let argv = argv.into_iter().map(str::to_owned).collect::<Vec<_>>();
            assert!(!matches!(
                provider::command::<OpenObserveProvider>(&argv, false),
                CommandRunOutcome::Proposed { .. }
            ));
        }
    }

    #[test]
    fn fixed_aggregate_bodies_are_bounded_on_every_step() {
        let sessions = r#"{"hits":[{"trace_id":"0af7651916cd43dd8448eb211c80319c"}],"total":1}"#;
        let empty = r#"{"hits":[],"total":0}"#;
        for (name, input, answers, sizes) in [
            (
                "agent-stats",
                json!({"agent":"reviewer"}),
                vec![sessions, empty, empty],
                vec![50, 1, 50],
            ),
            (
                "agent-stats",
                json!({"agent":"reviewer"}),
                vec![empty, empty],
                vec![50, 50],
            ),
            (
                "broker-usage",
                json!({"view":"usage"}),
                vec![empty],
                vec![21],
            ),
            (
                "broker-usage",
                json!({"view":"denials"}),
                vec![empty],
                vec![21],
            ),
        ] {
            let (result, bodies) = capture(name, input, &answers);
            result.expect("result");
            assert_eq!(bodies.len(), sizes.len());
            for (body, size) in bodies.iter().zip(sizes) {
                assert_eq!(body["query"]["end_time"], NOW);
                assert_eq!(body["query"]["start_time"], NOW - 300_000_000);
                assert_eq!(body["query"]["size"], size);
                let sql = body["query"]["sql"].as_str().unwrap();
                assert!(!sql.contains("GROUP BY trace_id"));
                if name == "broker-usage" {
                    assert!(!sql.contains("actor_id"));
                }
            }
        }
    }
    fn store_of(rows: u64) -> impl FnMut(Request) -> Result<Response, HttpError> {
        move |request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let size = body["query"]["size"].as_u64().unwrap();
            let hits: Vec<Value> = (0..rows.min(size))
                .map(|index| json!({"trace_id":"0af7651916cd43dd8448eb211c80319c","bucket":index,"calls":index}))
                .collect();
            Ok(response(
                &json!({"hits":hits,"total":hits.len()}).to_string(),
            ))
        }
    }

    /// One row holding the columns the statement selects, or `None` when it names one that was never
    /// ingested, which OpenObserve refuses.
    fn select(sql: &str, row: &Value) -> Option<Value> {
        let (columns, _) = sql.strip_prefix("SELECT ")?.split_once(" FROM ")?;
        columns
            .split(", ")
            .map(|column| Some((column.to_owned(), row.get(column)?.clone())))
            .collect::<Option<serde_json::Map<_, _>>>()
            .map(Value::Object)
    }

    /// A `gateway.session` span's columns, under the names dekopon's own spans are stored with.
    fn session_span(trace: u32, channel: &str, thread: &str, started: u64, ended: u64) -> Value {
        json!({
            "trace_id": format!("{trace:032x}"),
            "operation_name": "gateway.session",
            "agent": "reviewer",
            "conversation_id": channel,
            "conversation_thread": thread,
            "conversation_kind": "channel",
            "conversation_container": "",
            "start_time": (NOW - started * 1_000_000) * 1_000,
            "end_time": (NOW - ended * 1_000_000) * 1_000,
        })
    }

    fn found(hits: Vec<Option<Value>>) -> Response {
        match hits.into_iter().collect::<Option<Vec<Value>>>() {
            Some(hits) => response(&json!({"total":hits.len(),"hits":hits}).to_string()),
            None => Response {
                status: 400,
                ..response(include_str!(
                    "../tests/fixtures/search-400-absent-column.json"
                ))
            },
        }
    }

    /// One session in the two-person store, and when it started and ended, in seconds before `NOW`.
    struct Recorded {
        trace: u32,
        person: Option<&'static str>,
        channel: &'static str,
        thread: &'static str,
        started: u64,
        ended: u64,
    }

    /// A store that holds `sessions` and answers the two statements `openobserve sessions` writes.
    ///
    /// It applies the search window the way OpenObserve does, to when a record was made and when a
    /// span started, and answers spans in recorded order.
    fn person_store(sessions: &[Recorded], calls: &mut Vec<Value>, request: &Request) -> Response {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let sql = body["query"]["sql"].as_str().unwrap().to_owned();
        let start = body["query"]["start_time"].as_u64().unwrap();
        let at = |before: u64| NOW - before * 1_000_000;
        let recorded = sessions
            .iter()
            .filter(|session| at(session.started) >= start);
        let hits: Vec<Option<Value>> = if request.uri.ends_with("type=logs") {
            recorded
                .filter(|session| {
                    session
                        .person
                        .is_some_and(|person| sql.contains(&format!("principal = '{person}'")))
                })
                .map(|session| {
                    Some(json!({"trace_id":format!("{:032x}", session.trace),"decided_at":at(session.started)}))
                })
                .collect()
        } else {
            recorded
                .filter(|session| sql.contains(&format!("'{:032x}'", session.trace)))
                .map(|session| {
                    let span = session_span(
                        session.trace,
                        session.channel,
                        session.thread,
                        session.started,
                        session.ended,
                    );
                    select(&sql, &span)
                })
                .collect()
        };
        calls.push(body);
        found(hits)
    }

    fn two_people() -> Vec<Recorded> {
        let session = |trace, person, (channel, thread), started, ended| Recorded {
            trace,
            person,
            channel,
            thread,
            started,
            ended,
        };
        // A direct chat, and one thread each in a channel the two people share.
        let direct = ("15550100", "");
        let alices = ("room", "1700000000.000100");
        let bobs = ("room", "1700000000.000200");
        vec![
            session(1, Some("alice"), direct, 900, 800),
            session(2, Some("bob"), bobs, 700, 650),
            session(3, Some("alice"), alices, 600, 100),
            session(4, Some("alice"), direct, 500, 400),
            // Nobody asked the broker for anything, so nobody can be named.
            session(5, None, direct, 300, 200),
            // Started before a one-hour lookback and finished inside it.
            session(6, Some("alice"), alices, 7_200, 3_000),
            // Finished before a one-hour lookback opened.
            session(7, Some("alice"), alices, 7_200, 3_601),
        ]
    }

    fn sessions_of(person: &str, now: u64) -> (Value, Vec<Value>) {
        let recorded = two_people();
        let mut calls = Vec::new();
        let answer = invoke_with(
            "person-sessions",
            json!({"person":person,"sinceSeconds":3600}),
            &settings(),
            now,
            |request| Ok(person_store(&recorded, &mut calls, &request)),
        )
        .expect("an answer");
        (answer, calls)
    }

    fn listed(answer: &Value) -> Vec<u64> {
        answer["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| u64::from_str_radix(row["traceId"].as_str().unwrap(), 16).unwrap())
            .collect()
    }

    #[test]
    fn one_persons_finished_sessions_are_listed_newest_first_and_name_nobody() {
        let (alice, calls) = sessions_of("alice", NOW);
        assert_eq!(listed(&alice), [3, 4, 1, 6]);
        assert_eq!(calls.len(), 2);
        for call in &calls {
            assert_eq!(call["query"]["start_time"], NOW - 7 * 3_600 * 1_000_000);
            assert_eq!(call["query"]["end_time"], NOW);
        }
        let rows = alice["rows"].as_array().unwrap();
        for row in rows {
            let keys: Vec<&String> = row.as_object().unwrap().keys().collect();
            assert_eq!(keys, ["agent", "conversation", "endedAtUs", "traceId"]);
        }
        assert_eq!(rows[0]["agent"], "reviewer");
        assert_eq!(rows[0]["endedAtUs"], NOW - 100_000_000);
        assert_eq!(rows[0]["conversation"], rows[3]["conversation"]);
        assert_eq!(rows[1]["conversation"], rows[2]["conversation"]);
        assert_ne!(rows[0]["conversation"], rows[1]["conversation"]);
        let text = alice.to_string();
        for identity in ["alice", "bob", "15550100", "room", "1700000000"] {
            assert!(!text.contains(identity), "{identity}: {text}");
        }
        let (bob, _) = sessions_of("bob", NOW);
        assert_eq!(listed(&bob), [2]);
        // Two threads in one channel are two conversations.
        assert!(bob["rows"][0]["conversation"].is_string());
        assert_ne!(bob["rows"][0]["conversation"], rows[0]["conversation"]);
    }

    #[test]
    fn the_same_sessions_read_again_later_give_the_same_output() {
        let (first, _) = sessions_of("bob", NOW);
        let (later, _) = sessions_of("bob", NOW + 60_000_000);
        assert_eq!(first.to_string(), later.to_string());
        // Two that ended together keep one order, whichever the store answers first.
        let span = |trace: u32| session_span(trace, "", "", 60, 0);
        let traces = json!({"hits":[span(1), span(2)]}).to_string();
        let read = |spans: Value| {
            let spans = json!({ "hits": spans }).to_string();
            let input = json!({"person":"alice","sinceSeconds":300});
            capture("person-sessions", input, &[&traces, &spans])
                .0
                .expect("an answer")
        };
        let answer = read(json!([span(1), span(2)]));
        assert_eq!(answer, read(json!([span(2), span(1)])));
        assert!(answer["rows"][0]["conversation"].is_null());
    }

    #[test]
    fn a_person_with_no_sessions_gets_an_empty_list() {
        let (answer, calls) = sessions_of("carol", NOW);
        assert_eq!(
            answer,
            json!({"rows":[],"returned":0,"total":0,"truncated":false,"omittedRows":0})
        );
        assert_eq!(calls.len(), 1);
    }

    #[test]
    fn a_person_with_more_traces_than_one_read_takes_is_reported_truncated() {
        for (traces, truncated) in [(200, false), (201, true)] {
            let recorded: Vec<Recorded> = (1..=traces)
                .map(|trace| Recorded {
                    trace,
                    person: Some("alice"),
                    channel: "",
                    thread: "",
                    started: 60,
                    ended: 30,
                })
                .collect();
            let mut calls = Vec::new();
            let answer = invoke_with(
                "person-sessions",
                json!({"person":"alice","sinceSeconds":300}),
                &settings(),
                NOW,
                |request| Ok(person_store(&recorded, &mut calls, &request)),
            )
            .expect("an answer");
            assert_eq!(answer["returned"], 200);
            assert_eq!(answer["truncated"], truncated);
            assert_eq!(answer["total"].is_null(), truncated);
            assert_eq!(calls[0]["query"]["size"], 201);
        }
    }

    const CHANNEL: &str = "c0example";
    const ONE: &str = "1700000000.000100";
    const OTHER: &str = "1700000000.000200";
    const PROMPT: &str = "PROMPT-TEXT";
    const TOOL_OUTPUT: &str = "TOOL-OUTPUT";

    /// One `prompt.model_turn` span. `said` is what it answered and the tools it called, or `None`
    /// for a turn that failed before it answered.
    struct Turn {
        trace: u32,
        number: u32,
        started: u64,
        prompt: String,
        said: Option<(&'static str, Vec<(&'static str, String)>)>,
    }

    impl Turn {
        fn new(trace: u32, number: u32, started: u64) -> Self {
            Self {
                trace,
                number,
                started,
                prompt: format!("{PROMPT} {TOOL_OUTPUT}"),
                said: None,
            }
        }

        fn said(mut self, answer: &'static str, calls: &[(&'static str, &str)]) -> Self {
            let calls = calls
                .iter()
                .map(|(name, arguments)| (*name, (*arguments).to_owned()))
                .collect();
            self.said = Some((answer, calls));
            self
        }

        /// The `events` column: one JSON array as a string, each event's `name` first, the answer
        /// after the prompts and another event after it. The prompt quotes an answer event, as one
        /// about this telemetry would.
        fn events(&self) -> String {
            let quoted = r#"{"name":"agent.model.answer","answer":"IMITATION"}"#;
            let prompt = json!(format!("{} {quoted}", self.prompt));
            let mut events = format!(r#"[{{"name":"agent.model.prompt","prompt":{prompt}}}"#);
            if let Some((answer, calls)) = &self.said {
                let calls: Vec<Value> = calls
                    .iter()
                    .enumerate()
                    .map(|(index, (name, arguments))| {
                        json!({"id":format!("call_{index}"),"type":"function","function":{"name":name,"arguments":arguments}})
                    })
                    .collect();
                let calls = json!(json!(calls).to_string());
                let answer = json!(answer);
                events.push_str(&format!(
                    r#",{{"name":"agent.model.answer","tool_calls":{calls},"_timestamp":1,"answer":{answer}}},{{"name":"accounting.model.turn","outcome":"succeeded"}}"#
                ));
            }
            events.push(']');
            events
        }
    }

    /// A store that holds one conversation's sessions and turns and answers the two statements
    /// `openobserve answers` writes, oldest first, whatever order they ask for.
    ///
    /// It makes the cut only when it is asked for, and otherwise answers the whole `events`.
    struct Conversations {
        sessions: Vec<Value>,
        turns: Vec<Turn>,
        calls: Vec<Value>,
        answered_bytes: usize,
    }

    impl Conversations {
        fn new(sessions: Vec<Value>, turns: Vec<Turn>) -> Self {
            Self {
                sessions,
                turns,
                calls: Vec::new(),
                answered_bytes: 0,
            }
        }

        fn send(&mut self, request: &Request) -> Response {
            assert!(request.uri.ends_with("type=traces"), "{}", request.uri);
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let sql = body["query"]["sql"].as_str().unwrap().to_owned();
            let size = usize::try_from(body["query"]["size"].as_u64().unwrap()).unwrap();
            let opened = body["query"]["start_time"].as_u64().unwrap() * 1_000;
            self.calls.push(body);
            let newest = |rows: &mut Vec<Value>, key: &str| {
                rows.sort_by_key(|row| std::cmp::Reverse(row[key].as_u64()));
                rows.truncate(size);
                rows.reverse();
            };
            let answer = if sql.contains("operation_name = 'gateway.session'") {
                let mut spans: Vec<Value> = self
                    .sessions
                    .iter()
                    .filter(|span| span["start_time"].as_u64().unwrap() >= opened)
                    .filter(|span| {
                        ["conversation_id", "conversation_thread"]
                            .iter()
                            .all(|key| {
                                sql.contains(&format!("{key} = '{}'", span[*key].as_str().unwrap()))
                            })
                    })
                    .cloned()
                    .collect();
                newest(&mut spans, "end_time");
                found(spans.iter().map(|span| select(&sql, span)).collect())
            } else {
                assert!(
                    sql.contains("operation_name = 'prompt.model_turn'"),
                    "{sql}"
                );
                let marker = r#"{"name":"agent.model.answer""#;
                let cut = format!(
                    "CASE WHEN strpos(events, '{marker}') > 0 THEN substr(events, strpos(events, '{marker}')) END AS answered"
                );
                let mut turns: Vec<Value> = self
                    .turns
                    .iter()
                    .filter(|turn| sql.contains(&format!("'{:032x}'", turn.trace)))
                    .map(|turn| {
                        let events = turn.events();
                        let answered = if sql.contains(&cut) {
                            events.find(marker).map(|at| events[at..].to_owned())
                        } else {
                            Some(events)
                        };
                        json!({
                            "trace_id": format!("{:032x}", turn.trace),
                            "start_time": (NOW - turn.started * 1_000_000) * 1_000,
                            "model_turn": turn.number.to_string(),
                            "answered": answered,
                        })
                    })
                    .collect();
                newest(&mut turns, "start_time");
                found(turns.into_iter().map(Some).collect())
            };
            self.answered_bytes += answer.body.len();
            answer
        }

        fn try_read(&mut self, thread: &str, since: u64) -> Result<Value, ProviderError> {
            let input = json!({"conversation":CHANNEL,"thread":thread,"sinceSeconds":since});
            invoke_with("conversation-answers", input, &settings(), NOW, |request| {
                Ok(self.send(&request))
            })
        }

        fn read(&mut self, thread: &str) -> Value {
            self.try_read(thread, 3_600).expect("an answer")
        }
    }

    fn two_threads() -> Conversations {
        Conversations::new(
            vec![
                session_span(1, CHANNEL, ONE, 900, 800),
                session_span(2, CHANNEL, OTHER, 700, 600),
                session_span(3, CHANNEL, ONE, 500, 400),
            ],
            vec![
                Turn::new(1, 1, 890).said("first answer", &[]),
                Turn::new(2, 1, 690).said("other answer", &[("other.tool", "{}")]),
                Turn::new(3, 1, 490).said("", &[("gh.read", r#"{"number":7}"#)]),
                Turn::new(3, 2, 450).said("second answer", &[]),
            ],
        )
    }

    #[test]
    fn naming_one_thread_returns_only_its_answers_and_the_channel_alone_returns_neither() {
        let mut store = two_threads();
        assert_eq!(
            store.read(ONE),
            json!({
                "rows": [
                    {
                        "traceId": format!("{:032x}", 3),
                        "agent": "reviewer",
                        "endedAtUs": NOW - 400_000_000,
                        "answer": "second answer",
                        "toolCalls": [{"name":"gh.read","arguments":r#"{"number":7}"#}],
                    },
                    {
                        "traceId": format!("{:032x}", 1),
                        "agent": "reviewer",
                        "endedAtUs": NOW - 800_000_000,
                        "answer": "first answer",
                        "toolCalls": [],
                    },
                ],
                "returned": 2, "total": 2, "truncated": false, "omittedRows": 0,
            })
        );
        assert_eq!(store.calls.len(), 2);
        let other = store.read(OTHER);
        assert_eq!(listed(&other), [2]);
        assert_eq!(other["rows"][0]["answer"], "other answer");

        // The channel alone: an empty list for one request, and no turn is asked for.
        let mut store = two_threads();
        let empty = json!({"rows":[],"returned":0,"total":0,"truncated":false,"omittedRows":0});
        assert_eq!(store.read(""), empty);
        assert_eq!(store.calls.len(), 1);
        // Leaving the thread out is the same read.
        let input = json!({"conversation":CHANNEL,"sinceSeconds":3600});
        let unnamed = invoke_with("conversation-answers", input, &settings(), NOW, |request| {
            Ok(store.send(&request))
        });
        assert_eq!(unnamed.expect("an answer"), empty);
        // What was said outside every thread is the channel's own.
        store.sessions.push(session_span(4, CHANNEL, "", 300, 200));
        assert_eq!(listed(&store.read("")), [4]);
        assert_eq!(listed(&store.read(OTHER)), [2]);
    }

    #[test]
    fn a_conversation_named_in_capitals_is_read_as_recorded() {
        let mut store = two_threads();
        let input = json!({"conversation":"C0EXAMPLE","thread":ONE,"sinceSeconds":3600});
        let answer = invoke_with("conversation-answers", input, &settings(), NOW, |request| {
            Ok(store.send(&request))
        });
        assert_eq!(listed(&answer.expect("an answer")), [3, 1]);
    }

    #[test]
    fn a_message_of_many_turns_gives_the_last_answer_and_every_tool_call_in_order() {
        // Eleven turns, so that turn 10 and turn 2 sort differently as text.
        let arguments: Vec<String> = (1..=11)
            .map(|turn| format!(r#"{{"turn":{turn}}}"#))
            .collect();
        let mut turns: Vec<Turn> = (1..=11_u32)
            .map(|number| {
                let arguments = arguments[number as usize - 1].as_str();
                Turn::new(1, number, 900 - u64::from(number)).said(
                    "working on it",
                    &[("a.read", arguments), ("b.read", arguments)],
                )
            })
            .collect();
        turns.push(Turn::new(1, 12, 880).said("done", &[]));
        let sessions = vec![session_span(1, CHANNEL, ONE, 900, 800)];
        let mut store = Conversations::new(sessions, turns);
        let answer = store.read(ONE);
        assert_eq!(answer["rows"][0]["answer"], "done");
        let expected: Vec<Value> = arguments
            .iter()
            .flat_map(|arguments| {
                ["a.read", "b.read"].map(|name| json!({"name":name,"arguments":arguments}))
            })
            .collect();
        assert_eq!(answer["rows"][0]["toolCalls"], json!(expected));

        // An earlier turn's text is not the final answer when the last turn recorded none.
        store.turns.push(Turn::new(1, 13, 870));
        let answer = store.read(ONE);
        assert!(answer["rows"][0]["answer"].is_null(), "{answer}");
        assert_eq!(answer["rows"][0]["toolCalls"], json!(expected));
    }

    #[test]
    fn a_long_prompt_is_neither_fetched_nor_shown() {
        let mut turns = vec![
            Turn::new(1, 1, 890).said("", &[("gh.read", r#"{"number":7}"#)]),
            Turn::new(1, 2, 880).said("short answer", &[]),
            // No answer to cut to, which must not mean the whole string.
            Turn::new(2, 1, 490),
        ];
        for turn in &mut turns {
            turn.prompt = format!("{PROMPT} {} {TOOL_OUTPUT}", "x".repeat(500 * 1024));
            assert!(turn.events().len() > 500 * 1024);
        }
        let sessions = vec![
            session_span(1, CHANNEL, ONE, 900, 800),
            session_span(2, CHANNEL, ONE, 500, 400),
        ];
        let mut store = Conversations::new(sessions, turns);
        let answer = store.read(ONE);
        assert!(store.answered_bytes < 4 * 1024, "{}", store.answered_bytes);
        assert!(answer["rows"][0]["answer"].is_null());
        assert_eq!(answer["rows"][1]["answer"], "short answer");
        let text = answer.to_string();
        for hidden in [PROMPT, TOOL_OUTPUT, "IMITATION", "xxx"] {
            assert!(!text.contains(hidden), "{hidden}");
        }
    }

    #[test]
    fn answers_are_kept_by_when_the_message_ended() {
        let sessions = vec![
            // Started before the one-hour lookback and finished inside it.
            session_span(1, CHANNEL, ONE, 7_200, 3_599),
            // Finished before it opened.
            session_span(2, CHANNEL, ONE, 7_200, 3_601),
        ];
        let turns = vec![
            Turn::new(1, 1, 7_100).said("kept", &[]),
            Turn::new(2, 1, 7_100).said("too old", &[]),
        ];
        let mut store = Conversations::new(sessions, turns);
        let answer = store.read(ONE);
        assert_eq!(listed(&answer), [1]);
        assert_eq!(answer["rows"][0]["answer"], "kept");
        assert_eq!(answer["truncated"], false);
        for call in &store.calls {
            assert_eq!(call["query"]["start_time"], NOW - 7 * 3_600 * 1_000_000);
            assert_eq!(call["query"]["end_time"], NOW);
        }
        assert!(
            !store.calls[1]["query"]["sql"]
                .to_string()
                .contains(&format!("{:032x}", 2))
        );
        assert_eq!(listed(&store.try_read(ONE, 86_400).unwrap()), [1, 2]);
    }

    #[test]
    fn more_messages_or_turns_than_one_read_takes_is_reported_truncated() {
        for (messages, truncated) in [(200, false), (201, true)] {
            let sessions = (1..=messages)
                .map(|trace| {
                    let started = 3_000 - u64::from(trace) * 10;
                    session_span(trace, CHANNEL, ONE, started, started - 5)
                })
                .collect();
            let answer = Conversations::new(sessions, vec![]).read(ONE);
            assert_eq!(answer["returned"], 200);
            assert_eq!(answer["rows"][0]["traceId"], format!("{messages:032x}"));
            assert_eq!(answer["truncated"], truncated);
            assert_eq!(answer["total"].is_null(), truncated);
        }
        // Past the turn limit the older message would be missing its first turn, so it is left out.
        for (older, rows) in [(400, vec![2, 1]), (401, vec![2])] {
            let sessions = vec![
                session_span(1, CHANNEL, ONE, 3_000, 2_000),
                session_span(2, CHANNEL, ONE, 1_900, 1_000),
            ];
            let turns = (1..=older)
                .map(|number| Turn::new(1, number, 2_900 - u64::from(number)))
                .chain((1..=600).map(|number| Turn::new(2, number, 1_800 - u64::from(number))))
                .map(|turn| turn.said("ok", &[]))
                .collect();
            let answer = Conversations::new(sessions, turns).read(ONE);
            assert_eq!(listed(&answer), rows);
            assert_eq!(answer["truncated"], older == 401);
            assert_eq!(answer["total"].is_null(), older == 401);
        }
    }

    #[test]
    fn an_unreadable_answer_fails_the_read_and_names_its_trace() {
        let trace = format!("{:032x}", 1);
        let sessions = json!({"hits":[session_span(1, CHANNEL, ONE, 900, 800)]}).to_string();
        for answered in [
            r#"{"name":"agent.model.answer","answer":"cut sho"#,
            r#"{"name":"agent.model.answer","answer":"x","tool_calls":"[{"}]"#,
        ] {
            let turns = json!({"hits":[{"trace_id":trace,"start_time":NOW,"answered":answered}]})
                .to_string();
            let input = json!({"conversation":CHANNEL,"thread":ONE,"sinceSeconds":3600});
            let (result, _) = capture("conversation-answers", input, &[&sessions, &turns]);
            let error = result.expect_err("unreadable");
            assert_eq!(error.code, "upstream-failure");
            assert!(error.message.contains(&trace), "{error}");
            assert!(error.message.contains("EOF while parsing"), "{error}");
        }
    }

    #[test]
    fn a_trace_longer_than_its_limit_is_reported_truncated() {
        let input =
            json!({"traceId":"0af7651916cd43dd8448eb211c80319c","sinceSeconds":300,"limit":2});
        let answer = invoke_with("trace", input.clone(), &settings(), NOW, store_of(5)).unwrap();
        assert_eq!(answer["returned"], 2);
        assert_eq!(answer["rows"].as_array().unwrap().len(), 2);
        assert_eq!(answer["truncated"], true);
        assert!(answer["total"].is_null());
        assert!(answer["omittedRows"].is_null());
        let mut table = input;
        table["format"] = json!("table");
        let answer = invoke_with("trace", table, &settings(), NOW, store_of(5)).unwrap();
        let text = answer.as_str().unwrap();
        assert!(
            text.ends_with("-- 2 rows; truncated, more rows matched\n"),
            "{text}"
        );
    }

    #[test]
    fn broker_usage_and_denials_past_their_limit_are_reported_truncated() {
        for view in ["usage", "denials"] {
            let answer = invoke_with(
                "broker-usage",
                json!({"view":view,"limit":2}),
                &settings(),
                NOW,
                store_of(5),
            )
            .unwrap();
            assert_eq!(answer["truncated"], true, "{view}");
            assert_eq!(answer["returned"], 2, "{view}");
            assert!(answer["total"].is_null() && answer["omittedRows"].is_null());
        }
    }

    #[test]
    fn exactly_limit_rows_is_complete() {
        let input =
            json!({"traceId":"0af7651916cd43dd8448eb211c80319c","sinceSeconds":300,"limit":2});
        let answer = invoke_with("trace", input, &settings(), NOW, store_of(2)).unwrap();
        assert_eq!(answer["total"], 2);
        assert_eq!(answer["truncated"], false);
        assert_eq!(answer["omittedRows"], 0);
    }

    #[test]
    fn stats_do_not_claim_turn_outcomes_they_cannot_measure() {
        let sessions = r#"{"hits":[{"trace_id":"00000000000000000000000000000001"}],"total":1}"#;
        let turns = include_str!("../tests/fixtures/agent-turns.json");
        let empty = r#"{"hits":[],"total":0}"#;
        let (answer, _) = capture(
            "agent-stats",
            json!({"agent":"reviewer"}),
            &[sessions, turns, empty],
        );
        let answer = answer.unwrap();
        assert_eq!(answer["turns"]["count"], 41);
        assert!(answer["turns"]["succeeded"].is_null());
        assert!(answer["turns"]["failed"].is_null());
    }

    #[test]
    fn stats_include_a_retry_without_counting_an_extra_turn() {
        let sessions = r#"{"hits":[{"trace_id":"00000000000000000000000000000001"}],"total":1}"#;
        // Two turns (100 and 300 ms). The second's first attempt failed without usage.
        let turns = r#"{"hits":[{"turns":2,"p50":200000.0,"p95":300000.0,
            "input_tokens":140,"cached_input_tokens":25,"output_tokens":30,
            "reasoning_output_tokens":7,"total_tokens":170}],"total":1}"#;
        let (answer, bodies) = capture(
            "agent-stats",
            json!({"agent":"test"}),
            &[sessions, turns, r#"{"hits":[],"total":0}"#],
        );
        assert_eq!(bodies.len(), 3);
        let sql = bodies[1]["query"]["sql"].as_str().unwrap();
        assert!(sql.contains("operation_name = 'model.complete'"), "{sql}");
        let answer = answer.unwrap();
        assert_eq!(answer["turns"]["count"], 2);
        assert_eq!(answer["turns"]["durationMs"], json!({"p50":200,"p95":300}));
        assert_eq!(
            answer["tokens"],
            json!({
                "input": 60 + 80, "cachedInput": 10 + 15, "output": 12 + 18,
                "reasoningOutput": 3 + 4, "total": 72 + 98
            })
        );
    }

    #[test]
    fn stats_refusals_are_classified_without_repeating_upstream_data() {
        for (body, hint) in [
            (
                include_str!("../tests/fixtures/search-400-type-error.json"),
                "the statement was rejected because a function does not accept the column type",
            ),
            (
                include_str!("../tests/fixtures/search-400-absent-column.json"),
                "the statement was rejected because a required column is absent from the stream",
            ),
            (
                include_str!("../tests/fixtures/search-400-sql-error.json"),
                "the statement was rejected; the store did not report a recognized failure kind",
            ),
        ] {
            let mut calls = 0;
            let mut statements = Vec::new();
            let error = invoke_with("agent-stats", json!({"agent":"reviewer"}), &settings(), NOW, |request| {
                statements.push(serde_json::from_slice::<Value>(&request.body).unwrap()["query"]["sql"].as_str().unwrap().to_owned());
                calls += 1;
                Ok(if calls == 1 {
                    response(r#"{"hits":[{"trace_id":"00000000000000000000000000000001"}],"total":1}"#)
                } else if calls == 2 {
                    Response { status: 400, ..response(body) }
                } else {
                    response(r#"{"hits":[],"total":0}"#)
                })
            }).expect_err("refusal");
            assert_eq!(error.code, "upstream-failure");
            assert_eq!(
                error.message,
                format!(
                    "openobserve.agent-stats (openobserve stats): the store answered 400 ({hint})"
                )
            );
            let upstream: Value = serde_json::from_str(body).unwrap();
            for key in ["message", "error_detail"] {
                if let Some(text) = upstream[key].as_str() {
                    assert!(!error.message.contains(text));
                }
            }
            for sql in statements {
                assert!(!error.message.contains(&sql));
            }
            assert!(calls <= 3);
        }
    }

    #[test]
    fn stats_with_sessions_use_three_requests_and_null_sums_fold_to_zero() {
        let empty = r#"{"hits":[],"total":0}"#;
        let sessions = r#"{"hits":[{"trace_id":"00000000000000000000000000000001"}],"total":1}"#;
        let turns = r#"{"hits":[{"turns":0,"input_tokens":null,"cached_input_tokens":null,"output_tokens":null,"reasoning_output_tokens":null,"total_tokens":null,"p50":null,"p95":null}],"total":1}"#;
        for (first, answers, expected) in [
            (sessions, vec![sessions, turns, empty], 3),
            (empty, vec![empty, empty], 2),
        ] {
            let (answer, bodies) = capture("agent-stats", json!({"agent":"reviewer"}), &answers);
            let answer = answer.expect("null aggregates are valid");
            assert_eq!(bodies.len(), expected, "{first}");
            if expected == 3 {
                assert_eq!(bodies[1]["query"]["size"], 1);
            }
            assert_eq!(
                answer["tokens"],
                json!({"input":0,"cachedInput":0,"output":0,"reasoningOutput":0,"total":0})
            );
            assert_eq!(answer["turns"]["durationMs"], json!({"p50":0,"p95":0}));
        }
    }

    #[test]
    fn provider_bodies_bound_loads_to_the_latest_boot_and_at_most_one_day() {
        // Real log keys: the load precedes broker.started by 0.4 s. The preceding
        // boot's load must not leak into this startup's providers.
        let boot = NOW - 2_000_000;
        let previous = boot - 120_000_000;
        let loads = [
            json!({"_timestamp":previous-400_000,"level":"INFO","body":"provider.loaded","provider":"old","path":"old.wasm","artifact_bytes":12,"artifact_sha256":"001122334455","compile_ms":10,"capabilities":1,"command_words":1,"command_export":"run-command","target":"dekopon_broker_host","trace_id":"a","span_id":"b"}),
            json!({"_timestamp":boot-400_000,"level":"INFO","body":"provider.loaded","provider":"openobserve","path":"openobserve.wasm","artifact_bytes":12,"artifact_sha256":"aabbccddeeff","compile_ms":10,"capabilities":4,"command_words":3,"command_export":"run-command","target":"dekopon_broker_host","trace_id":"c","span_id":"d"}),
        ];
        let boot_sql = "SELECT _timestamp FROM \"dekopon\" WHERE body = 'broker.started' ORDER BY _timestamp DESC LIMIT 2";
        let load_sql = "SELECT provider, artifact_sha256, capabilities, command_words, command_export, compile_ms FROM \"dekopon\" WHERE provider IS NOT NULL AND artifact_sha256 IS NOT NULL ORDER BY _timestamp ASC LIMIT 200";
        for (latest, older, expected_start, returned) in [
            (boot, Some(previous), previous + 1, 1),
            (boot, None, boot - 300_000_000, 2),
            (NOW - 90_000_000_000, None, NOW - 86_400_000_000, 2),
            (NOW + 1, None, 0, 0),
        ] {
            let boots = if let Some(older) = older {
                json!({"hits":[{"_timestamp":latest,"level":"INFO","body":"broker.started","target":"dekopon_brokerd"},{"_timestamp":older,"body":"broker.started"}],"total":2})
            } else {
                json!({"hits":[{"_timestamp":latest,"body":"broker.started"}],"total":1})
            };
            let mut bodies = vec![];
            let result = invoke_with(
                "broker-providers",
                json!({"view":"providers", "sinceSeconds":86400}),
                &settings(),
                NOW,
                |request| {
                    let body: Value = serde_json::from_slice(&request.body).unwrap();
                    let answer = if bodies.is_empty() {
                        boots.clone()
                    } else {
                        let start = body["query"]["start_time"].as_u64().unwrap();
                        let end = body["query"]["end_time"].as_u64().unwrap();
                        let hits: Vec<_> = loads
                            .iter()
                            .filter(|row| {
                                let timestamp = row["_timestamp"].as_u64().unwrap();
                                timestamp >= start && timestamp <= end
                            })
                            .cloned()
                            .collect();
                        json!({"total":hits.len(),"hits":hits})
                    };
                    bodies.push(body);
                    Ok(response(&answer.to_string()))
                },
            )
            .expect("providers");
            assert_eq!(
                bodies[0]["query"],
                json!({"sql":boot_sql,"start_time":NOW-86_400_000_000,"end_time":NOW,"from":0,"size":2})
            );
            if latest > NOW {
                assert_eq!(bodies.len(), 1);
            } else {
                assert_eq!(result["bootedAtUs"], latest);
                assert_eq!(bodies.len(), 2);
                assert_eq!(
                    bodies[1]["query"],
                    json!({"sql":load_sql,"start_time":expected_start,"end_time":NOW,"from":0,"size":200})
                );
                assert!(NOW - expected_start <= 86_400_000_000);
                assert_eq!(result["providers"].as_array().unwrap().len(), returned);
                if older.is_some() {
                    assert_eq!(result["providers"][0]["provider"], "openobserve");
                }
            }
        }

        let (result, bodies) = capture(
            "broker-providers",
            json!({"view":"providers", "sinceSeconds":86400}),
            &[include_str!("../tests/fixtures/search-empty.json")],
        );
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["query"]["sql"], boot_sql);
        assert_eq!(
            result.expect("no broker start"),
            json!({"bootedAtUs":null,"providers":[],"truncated":false})
        );
    }

    #[test]
    fn usage_success_predicate_matches_broker_debug_outcome() {
        let fixture: Value =
            serde_json::from_str(include_str!("../tests/fixtures/broker-executions.json")).unwrap();
        let sql = super::backend::usage_sql("dekopon", "provider", 21);
        assert!(
            sql.contains("sum(CASE WHEN outcome = 'Succeeded' THEN 1 ELSE 0 END) AS succeeded")
        );
        let rows = fixture["hits"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let succeeded = rows
            .iter()
            .filter(|row| row["outcome"] == "Succeeded")
            .count();
        assert_eq!(succeeded, 1);
        // The SQL aggregate is returned by the store and passed through the usage fold.
        let aggregate = json!({"hits":[{"bucket":"openobserve","calls":rows.len(),"succeeded":succeeded}],"total":1});
        let (result, bodies) = capture(
            "broker-usage",
            json!({"view":"usage"}),
            &[&aggregate.to_string()],
        );
        assert_eq!(bodies[0]["query"]["sql"], sql);
        assert_eq!(result.unwrap()["rows"][0]["succeeded"], 1);
    }

    #[test]
    fn hostile_oversized_sessions_fan_out_to_at_most_fifty_unique_valid_ids() {
        let rows: Vec<Value> = (0..200)
            .map(|i| json!({"trace_id": format!("{i:032x}")}))
            .collect();
        let sessions = json!({"hits": rows, "total": 200}).to_string();
        let empty = r#"{"hits":[],"total":0}"#;
        let mut sql = String::new();
        let mut count = 0;
        invoke_with(
            "agent-stats",
            json!({"agent":"reviewer"}),
            &settings(),
            NOW,
            |request| {
                if count == 1 {
                    sql = serde_json::from_slice::<Value>(&request.body).unwrap()["query"]["sql"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                }
                let body = if count == 0 { sessions.as_str() } else { empty };
                count += 1;
                Ok(response(body))
            },
        )
        .expect("bounded result");
        assert_eq!(count, 3);
        assert!(sql.contains("'00000000000000000000000000000031'"));
        assert!(!sql.contains("'00000000000000000000000000000032'"));
        assert!(sql.ends_with("LIMIT 1"));
    }

    #[test]
    fn mismatched_views_oversized_windows_and_aggregate_since_cost_zero_requests() {
        for (name, input) in [
            (
                "broker-providers",
                json!({"view":"usage", "sinceSeconds":300}),
            ),
            ("broker-usage", json!({"view":"providers"})),
            (
                "broker-usage",
                json!({"view":"denials", "sinceSeconds":300}),
            ),
            (
                "agent-stats",
                json!({"agent":"reviewer", "sinceSeconds":300}),
            ),
            (
                "trace",
                json!({"traceId":"0af7651916cd43dd8448eb211c80319c", "sinceSeconds":86401}),
            ),
            (
                "broker-providers",
                json!({"view":"providers", "sinceSeconds":86401}),
            ),
            ("broker-usage", json!({"view":"usage", "by":"agent"})),
            ("search", json!({"sql":"SELECT 1"})),
            ("search", json!({"sql":"SELECT 1", "sinceSeconds":604_801})),
            (
                "search",
                json!({"sql":"SELECT 1", "sinceSeconds":60, "limit":501}),
            ),
            (
                "search",
                json!({"sql":"SELECT 1", "sinceSeconds":60, "signal":"metrics"}),
            ),
            ("search", json!({"sql":"DELETE FROM x", "sinceSeconds":60})),
            (
                "search",
                json!({"sql":"SELECT 1; SELECT 2", "sinceSeconds":60}),
            ),
            ("person-sessions", json!({"person":"alice"})),
            (
                "person-sessions",
                json!({"person":"alice", "sinceSeconds":86401}),
            ),
            ("person-sessions", json!({"person":"", "sinceSeconds":300})),
            (
                "person-sessions",
                json!({"person":"Alice", "sinceSeconds":300}),
            ),
            (
                "person-sessions",
                json!({"person":"al' OR '1'='1", "sinceSeconds":300}),
            ),
            ("conversation-answers", json!({"sinceSeconds":300})),
            (
                "conversation-answers",
                json!({"thread":ONE, "sinceSeconds":300}),
            ),
            (
                "conversation-answers",
                json!({"conversation":"", "sinceSeconds":300}),
            ),
            ("conversation-answers", json!({"conversation":CHANNEL})),
            (
                "conversation-answers",
                json!({"conversation":CHANNEL, "sinceSeconds":86401}),
            ),
            (
                "conversation-answers",
                json!({"conversation":"c' OR '1'='1", "sinceSeconds":300}),
            ),
            (
                "conversation-answers",
                json!({"conversation":CHANNEL, "thread":"1'--", "sinceSeconds":300}),
            ),
            (
                "conversation-answers",
                json!({"conversation":"c".repeat(257), "sinceSeconds":300}),
            ),
        ] {
            let error = invoke_with(name, input, &settings(), NOW, |_request| {
                panic!("HTTP on invalid input")
            })
            .expect_err("refused");
            assert_eq!(error.code, "invalid-input");
        }
    }
}
