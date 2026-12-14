//! Read-only OpenObserve telemetry through the typed Dekopon provider SDK.
use std::fmt;
use std::io::Write;

use dekopon_otel_query_core::grammar::Commands;
use dekopon_otel_query_core::query::{
    AgentStatsQuery, BrokerQuery, BrokerView, PersonSessionsQuery, Query, QueryError, TraceQuery,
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
    const COMMAND_WORDS: &'static [&'static str] = &["openobserve", "agent", "broker"];
    const DESCRIPTION: &'static str =
        "Reads configured OpenObserve telemetry with bounded generated queries";
    type Args = Commands;
    type Capabilities = (
        Trace,
        AgentStats,
        PersonSessions,
        BrokerProviders,
        BrokerUsage,
    );
    fn propose(args: Self::Args, _stdin_piped: bool) -> Result<Proposal<Self>, Usage> {
        let (name, input) =
            dekopon_otel_query_core::grammar::proposal(args.action).map_err(Usage::new)?;
        match name {
            "trace" => typed::<TraceInput, Trace>(input),
            "agent-stats" => typed::<AgentInput, AgentStats>(input),
            "person-sessions" => typed::<PersonSessionsInput, PersonSessions>(input),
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

/// Sanitized provider failure; no upstream body or owner setting is displayed.
#[derive(Debug)]
pub struct ProviderError {
    code: &'static str,
    message: String,
}
impl ProviderError {
    fn for_capability(mut self, name: &str) -> Self {
        if name == "agent-stats" {
            self.message = format!(
                "openobserve.agent-stats (agent stats / openobserve stats): {}",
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
    ($ty:ty, $name:literal, $description:literal, $input:ty) => {
        impl Capability for $ty {
            type Provider = OpenObserveProvider;
            const NAME: &'static str = $name;
            const DESCRIPTION: &'static str = $description;
            const EFFECT: EffectKind = EffectKind::ReadOnly;
            const RISK: RiskLevel = RiskLevel::Low;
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
    TraceInput
);
capability!(
    AgentStats,
    "agent-stats",
    "One agent's fixed five-minute sessions, turns, and decisions",
    AgentInput
);
capability!(
    PersonSessions,
    "person-sessions",
    "One named person's finished sessions within 24 hours, without conversation text",
    PersonSessionsInput
);
capability!(
    BrokerProviders,
    "broker-providers",
    "Broker boot and loaded providers within 24 hours",
    ProvidersInput
);
capability!(
    BrokerUsage,
    "broker-usage",
    "Five-minute broker usage or denials without per-actor groups",
    UsageInput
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
    #[test]
    fn help_uses_the_command_word_the_broker_routed() {
        use dekopon_provider_sdk::{CommandRunOutcome, provider};
        for (action, expected) in [
            ("trace", "Usage: openobserve trace"),
            ("stats", "Usage: agent stats"),
            ("sessions", "Usage: agent sessions"),
            ("providers", "Usage: broker providers"),
            ("usage", "Usage: broker usage"),
            ("denials", "Usage: broker denials"),
        ] {
            for help in ["-h", "--help"] {
                let argv = vec![action.to_owned(), help.to_owned()];
                let CommandRunOutcome::Rendered {
                    stdout,
                    stderr,
                    status,
                } = provider::command::<OpenObserveProvider>(&argv, false)
                else {
                    panic!("help must render for {action}");
                };
                assert_eq!(status, 0);
                assert!(stderr.is_empty());
                assert!(stdout.contains(expected), "{action}: {stdout}");
                if action == "sessions" && help == "--help" {
                    let text = stdout.split_whitespace().collect::<Vec<_>>().join(" ");
                    assert!(
                        text.contains("a session that asked the broker for nothing is not listed"),
                        "{stdout}"
                    );
                }
                if action == "stats" {
                    for spelling in [
                        "agent stats",
                        "openobserve stats",
                        "openobserve.agent-stats",
                    ] {
                        assert!(stdout.contains(spelling), "{stdout}");
                    }
                }
            }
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

    /// One session in the two-person store, and when it started and ended, in seconds before `NOW`.
    struct Recorded {
        trace: u32,
        person: Option<&'static str>,
        conversation: Value,
        started: u64,
        ended: u64,
    }

    /// A store that holds `sessions` and answers the two statements `agent sessions` writes.
    ///
    /// It applies the search window the way OpenObserve does, to when a record was made and when a
    /// span started, and answers spans in recorded order.
    fn person_store(sessions: &[Recorded], calls: &mut Vec<Value>, request: &Request) -> Response {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let sql = body["query"]["sql"].as_str().unwrap().to_owned();
        let start = body["query"]["start_time"].as_u64().unwrap();
        let at = |before: u64| NOW - before * 1_000_000;
        let found = sessions
            .iter()
            .filter(|session| at(session.started) >= start);
        let hits: Vec<Value> = if request.uri.ends_with("type=logs") {
            found
                .filter(|session| {
                    session
                        .person
                        .is_some_and(|person| sql.contains(&format!("principal = '{person}'")))
                })
                .map(|session| {
                    json!({"trace_id":format!("{:032x}", session.trace),"decided_at":at(session.started)})
                })
                .collect()
        } else {
            found
                .filter(|session| sql.contains(&format!("'{:032x}'", session.trace)))
                .map(|session| {
                    json!({
                        "trace_id": format!("{:032x}", session.trace),
                        "agent": "reviewer",
                        "conversation": session.conversation,
                        "end_time": at(session.ended) * 1_000,
                    })
                })
                .collect()
        };
        calls.push(body);
        response(&json!({"total":hits.len(),"hits":hits}).to_string())
    }

    fn two_people() -> Vec<Recorded> {
        let session = |trace, person, conversation: &str, started, ended| Recorded {
            trace,
            person,
            conversation: json!(conversation),
            started,
            ended,
        };
        vec![
            session(1, Some("alice"), "15550100", 900, 800),
            session(2, Some("bob"), "bob-room", 700, 650),
            session(3, Some("alice"), "alice-room", 600, 100),
            session(4, Some("alice"), "15550100", 500, 400),
            // Nobody asked the broker for anything, so nobody can be named.
            session(5, None, "15550100", 300, 200),
            // Started before a one-hour lookback and finished inside it.
            session(6, Some("alice"), "alice-room", 7_200, 3_000),
            // Finished before a one-hour lookback opened.
            session(7, Some("alice"), "alice-room", 7_200, 3_601),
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
        for identity in ["alice", "bob", "15550100", "room"] {
            assert!(!text.contains(identity), "{identity}: {text}");
        }
        assert_eq!(listed(&sessions_of("bob", NOW).0), [2]);
    }

    #[test]
    fn the_same_sessions_read_again_later_give_the_same_output() {
        let (first, _) = sessions_of("bob", NOW);
        let (later, _) = sessions_of("bob", NOW + 60_000_000);
        assert_eq!(first.to_string(), later.to_string());
        // Two that ended together keep one order, whichever the store answers first.
        let span = |trace: u32| json!({"trace_id":format!("{trace:032x}"),"agent":"reviewer","conversation":null,"end_time":NOW * 1_000});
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
                    conversation: Value::Null,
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
                    "openobserve.agent-stats (agent stats / openobserve stats): the store answered 400 ({hint})"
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
        // Real log keys: the load precedes broker_started by 0.4 s. The preceding
        // boot's load must not leak into this startup's providers.
        let boot = NOW - 2_000_000;
        let previous = boot - 120_000_000;
        let loads = [
            json!({"_timestamp":previous-400_000,"level":"INFO","message":"loaded broker provider","provider":"old","path":"old.wasm","artifact_bytes":12,"artifact_sha256":"001122334455","compile_ms":10,"capabilities":1,"command_words":1,"command_export":"run-command","target":"dekopon_broker_host","trace_id":"a","span_id":"b"}),
            json!({"_timestamp":boot-400_000,"level":"INFO","message":"loaded broker provider","provider":"openobserve","path":"openobserve.wasm","artifact_bytes":12,"artifact_sha256":"aabbccddeeff","compile_ms":10,"capabilities":4,"command_words":3,"command_export":"run-command","target":"dekopon_broker_host","trace_id":"c","span_id":"d"}),
        ];
        let boot_sql = "SELECT _timestamp FROM \"dekopon\" WHERE event = 'broker_started' ORDER BY _timestamp DESC LIMIT 2";
        let load_sql = "SELECT provider, artifact_sha256, capabilities, command_words, command_export, compile_ms FROM \"dekopon\" WHERE provider IS NOT NULL AND artifact_sha256 IS NOT NULL ORDER BY _timestamp ASC LIMIT 200";
        for (latest, older, expected_start, returned) in [
            (boot, Some(previous), previous + 1, 1),
            (boot, None, boot - 300_000_000, 2),
            (NOW - 90_000_000_000, None, NOW - 86_400_000_000, 2),
            (NOW + 1, None, 0, 0),
        ] {
            let boots = if let Some(older) = older {
                json!({"hits":[{"_timestamp":latest,"level":"INFO","event":"broker_started","target":"dekopon_brokerd"},{"_timestamp":older,"event":"broker_started"}],"total":2})
            } else {
                json!({"hits":[{"_timestamp":latest,"event":"broker_started"}],"total":1})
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
        ] {
            let error = invoke_with(name, input, &settings(), NOW, |_request| {
                panic!("HTTP on invalid input")
            })
            .expect_err("refused");
            assert_eq!(error.code, "invalid-input");
        }
    }
}
