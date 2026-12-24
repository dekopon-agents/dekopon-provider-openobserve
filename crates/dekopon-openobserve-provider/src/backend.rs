//! The OpenObserve backend: `plan` and `fold` for every word, and the SQL each one writes.
//!
//! Two facts about dekopon's own telemetry shape every statement here, and neither is in #250
//! because neither was known when it was written. Both are recorded in the README.
//!
//! 1. **`accounting.model.turn` is not a queryable column.** `dekopon-gatewayd` wires only the tracer
//!    provider, so a `tracing` event inside a span becomes an OTLP *span event*, and OpenObserve
//!    serializes a span's events into one `events` **string** column
//!    (`Span::events: String`). The identical usage numbers are real span attributes on the
//!    enclosing `prompt.model_turn` span, which fold to ordinary columns, so that is what
//!    `openobserve stats` reads. `dekopon-brokerd` does wire the logger provider since #217, so
//!    `broker.decision` / `broker.execution` really are rows in the logs stream, and
//!    `openobserve usage` and `openobserve denials` read them directly.
//! 2. **The agent id and the token counts are on different spans.** `agent` is on
//!    `gateway.session`; the usage attributes are on the `prompt.model_turn` spans beneath it. They
//!    are joined by `trace_id`, which is why `openobserve stats` plans a second statement from the first
//!    answer rather than emitting both at once.

use dekopon_otel_query_core::backend::Backend;
use dekopon_otel_query_core::fit::fit_rows;
use dekopon_otel_query_core::output::{AgentStats, Latency, Tokens, agent_stats, broker_providers};
use dekopon_otel_query_core::query::{
    BrokerView, MAX_CONVERSATION_MESSAGES, MAX_CONVERSATION_TURNS, MAX_PERSON_TRACES, MAX_SESSIONS,
    Query, QueryError, Signal, quote_literal,
};
use dekopon_otel_query_core::window::Window;
use dekopon_provider_sdk::provider::{Request, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::wire;

/// The span an agent's identity is on.
const SESSION_SPAN: &str = "gateway.session";
/// The span a model turn's usage is on.
const TURN_SPAN: &str = "prompt.model_turn";
/// The span event a turn's answer and tool calls are in.
const ANSWER_EVENT: &str = "agent.model.answer";
/// How that event begins inside the `events` string.
///
/// No prompt can imitate it: inside a JSON string every quote is escaped, so these bytes are only
/// ever the start of the event itself.
const ANSWER_EVENT_START: &str = r#"{"name":"agent.model.answer""#;
/// Broker provider loads precede the `broker_started` record in the same startup.
const PROVIDER_LOAD_LEAD_SECONDS: u64 = 300;
const MAX_PROVIDER_WINDOW_SECONDS: u64 = 86_400;
/// How long before the lookback a session may have started and still be found by its end.
///
/// The store selects a span by when it started, so a session that straddles the start of the
/// lookback is only found by searching from earlier.
const SESSION_LEAD_SECONDS: u64 = 6 * 60 * 60;

/// The OpenObserve `_search` backend, with the clock reading the plan was resolved against.
pub(crate) struct OpenObserve {
    now_us: u64,
}

impl OpenObserve {
    /// Builds a backend against one clock reading, taken once per invocation.
    pub(crate) fn at(now_us: u64) -> Self {
        Self { now_us }
    }

    fn window(&self, query: &Query) -> Window {
        query.scope().window(self.now_us)
    }

    /// The lookback, opened [`SESSION_LEAD_SECONDS`] earlier.
    fn session_window(&self, query: &Query) -> Window {
        let window = self.window(query);
        Window::between(
            window
                .start_us()
                .saturating_sub(SESSION_LEAD_SECONDS * 1_000_000),
            window.end_us(),
        )
    }
}

impl Backend for OpenObserve {
    fn plan(&self, query: &Query, prior: &[Response]) -> Result<Option<Request>, QueryError> {
        let scope = query.scope();
        let window = self.window(query);
        match query {
            Query::Search(search) if prior.is_empty() => {
                wire::search(scope, search.signal, &search.sql, window, search.limit + 1).map(Some)
            }
            Query::Trace(trace) if prior.is_empty() => wire::search(
                scope,
                Signal::Traces,
                &trace_sql(&scope.stream, &trace.trace_id, trace.limit + 1),
                window,
                trace.limit + 1,
            )
            .map(Some),
            Query::AgentStats(stats) => match prior.len() {
                0 => wire::search(
                    scope,
                    Signal::Traces,
                    &sessions_sql(&scope.stream, &stats.agent),
                    window,
                    MAX_SESSIONS,
                )
                .map(Some),
                1 => {
                    let traces = trace_ids(&prior[0], MAX_SESSIONS)?;
                    if traces.is_empty() {
                        // No sessions means no turns, and an `IN ()` is not a statement. The
                        // decisions query still runs: a denial does not need a session to exist.
                        return wire::search(
                            scope,
                            Signal::Logs,
                            &decisions_sql(&scope.stream, &stats.agent),
                            window,
                            MAX_SESSIONS,
                        )
                        .map(Some);
                    }
                    wire::search(
                        scope,
                        Signal::Traces,
                        &turns_sql(&scope.stream, &traces),
                        window,
                        1,
                    )
                    .map(Some)
                }
                2 if !trace_ids(&prior[0], MAX_SESSIONS)?.is_empty() => wire::search(
                    scope,
                    Signal::Logs,
                    &decisions_sql(&scope.stream, &stats.agent),
                    window,
                    MAX_SESSIONS,
                )
                .map(Some),
                _ => Ok(None),
            },
            Query::PersonSessions(sessions) => match prior.len() {
                0 => wire::search(
                    scope,
                    Signal::Logs,
                    &person_traces_sql(&scope.stream, &sessions.person),
                    self.session_window(query),
                    MAX_PERSON_TRACES + 1,
                )
                .map(Some),
                1 => {
                    let traces = trace_ids(&prior[0], MAX_PERSON_TRACES)?;
                    if traces.is_empty() {
                        return Ok(None);
                    }
                    wire::search(
                        scope,
                        Signal::Traces,
                        &finished_sessions_sql(&scope.stream, &traces),
                        self.session_window(query),
                        MAX_PERSON_TRACES + 1,
                    )
                    .map(Some)
                }
                _ => Ok(None),
            },
            Query::ConversationAnswers(answers) => match prior.len() {
                0 => wire::search(
                    scope,
                    Signal::Traces,
                    &conversation_sessions_sql(
                        &scope.stream,
                        &answers.conversation,
                        &answers.thread,
                    ),
                    self.session_window(query),
                    MAX_CONVERSATION_MESSAGES + 1,
                )
                .map(Some),
                1 => {
                    let (messages, _) = conversation_messages(&prior[0], window.start_us())?;
                    if messages.is_empty() {
                        return Ok(None);
                    }
                    wire::search(
                        scope,
                        Signal::Traces,
                        &answers_sql(&scope.stream, &messages),
                        self.session_window(query),
                        MAX_CONVERSATION_TURNS + 1,
                    )
                    .map(Some)
                }
                _ => Ok(None),
            },
            Query::Broker(broker) => match (broker.view, prior.len()) {
                (BrokerView::Providers, 0) => {
                    wire::search(scope, Signal::Logs, &boot_sql(&scope.stream), window, 2).map(Some)
                }
                (BrokerView::Providers, 1) => {
                    let boots = boot_timestamps(&prior[0])?;
                    match boots.first().copied() {
                        None => Ok(None),
                        Some(booted_at) if booted_at > window.end_us() => Ok(None),
                        Some(booted_at) => {
                            let start = booted_at
                                .saturating_sub(PROVIDER_LOAD_LEAD_SECONDS * 1_000_000)
                                .max(
                                    boots
                                        .get(1)
                                        .copied()
                                        .map_or(0, |previous| previous.saturating_add(1)),
                                )
                                .max(
                                    window
                                        .end_us()
                                        .saturating_sub(MAX_PROVIDER_WINDOW_SECONDS * 1_000_000),
                                );
                            wire::search(
                                scope,
                                Signal::Logs,
                                &loaded_providers_sql(&scope.stream),
                                Window::between(start, window.end_us()),
                                200,
                            )
                            .map(Some)
                        }
                    }
                }
                (BrokerView::Usage, 0) => wire::search(
                    scope,
                    Signal::Logs,
                    &usage_sql(&scope.stream, broker.by.column(), broker.limit + 1),
                    window,
                    broker.limit + 1,
                )
                .map(Some),
                (BrokerView::Denials, 0) => wire::search(
                    scope,
                    Signal::Logs,
                    &denials_sql(&scope.stream, broker.limit + 1),
                    window,
                    broker.limit + 1,
                )
                .map(Some),
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    fn fold(&self, query: &Query, responses: &[Response]) -> Result<Value, QueryError> {
        let scope = query.scope();
        match query {
            Query::Search(search) => {
                let response = responses
                    .first()
                    .ok_or_else(|| QueryError::upstream("the store answered nothing"))?;
                let (rows, partial) = wire::searched(response)?;
                let answer = fit_limited(rows, search.limit, partial, scope.max_output_bytes);
                if answer["returned"] == 0 && answer["truncated"] == true && !partial {
                    return Err(QueryError::invalid(
                        "the first row alone is larger than --max-output-bytes; select fewer columns, \
                         cut a long one with substr(), or raise --max-output-bytes",
                    ));
                }
                Ok(answer)
            }
            Query::Trace(trace) => {
                let response = responses
                    .first()
                    .ok_or_else(|| QueryError::upstream("the store answered nothing"))?;
                let (rows, _) = wire::hits(response)?;
                Ok(fit_limited(
                    rows,
                    trace.limit,
                    false,
                    scope.max_output_bytes,
                ))
            }
            Query::AgentStats(stats) => {
                let sessions = trace_ids(
                    responses
                        .first()
                        .ok_or_else(|| QueryError::upstream("the store answered nothing"))?,
                    MAX_SESSIONS,
                )?;
                let mut folded = AgentStats {
                    sessions: sessions.len() as u64,
                    truncated: sessions.len() as u32 >= MAX_SESSIONS,
                    ..AgentStats::default()
                };
                if !sessions.is_empty()
                    && let Some(response) = responses.get(1)
                {
                    let (rows, _) = wire::hits(response)?;
                    if let Some(row) = rows.first() {
                        folded.turns = number(row, "turns");
                        folded.latency = Latency {
                            p50: number(row, "p50") / 1_000,
                            p95: number(row, "p95") / 1_000,
                        };
                        folded.tokens = Tokens {
                            input: number(row, "input_tokens"),
                            cached_input: number(row, "cached_input_tokens"),
                            output: number(row, "output_tokens"),
                            reasoning_output: number(row, "reasoning_output_tokens"),
                            total: number(row, "total_tokens"),
                        };
                    }
                }
                if let Some(response) = responses.last().filter(|_| responses.len() > 1) {
                    let (rows, _) = wire::hits(response)?;
                    fold_decisions(&rows, &mut folded);
                }
                Ok(agent_stats(
                    &stats.agent,
                    self.window(query),
                    &folded,
                    scope.max_output_bytes,
                ))
            }
            Query::PersonSessions(_) => {
                // A person with no traces costs one request and has no sessions.
                let (spans, more) = match responses {
                    [traces, spans] => {
                        let (traces, _) = wire::hits(traces)?;
                        let (spans, _) = wire::hits(spans)?;
                        let most = MAX_PERSON_TRACES as usize;
                        let more = traces.len() > most || spans.len() > most;
                        (spans, more)
                    }
                    _ => (Vec::new(), false),
                };
                let rows = finished_sessions(&spans, self.window(query).start_us());
                let total = if more { None } else { Some(rows.len() as u64) };
                Ok(fit_rows(rows, total, scope.max_output_bytes))
            }
            Query::ConversationAnswers(_) => {
                // A conversation with no messages costs one request and has no answers.
                let (rows, more) = match responses {
                    [sessions, turns] => {
                        let (messages, more) =
                            conversation_messages(sessions, self.window(query).start_us())?;
                        let (turns, _) = wire::hits(turns)?;
                        let (rows, cut) = conversation_answers(messages, &turns)?;
                        (rows, more || cut)
                    }
                    _ => (Vec::new(), false),
                };
                let total = if more { None } else { Some(rows.len() as u64) };
                Ok(fit_rows(rows, total, scope.max_output_bytes))
            }
            Query::Broker(broker) => match broker.view {
                BrokerView::Providers => {
                    let booted_at = boot_timestamp(
                        responses
                            .first()
                            .ok_or_else(|| QueryError::upstream("the store answered nothing"))?,
                    )?;
                    let (rows, total) = match responses.get(1) {
                        Some(response) => wire::hits(response)?,
                        None => (Vec::new(), 0),
                    };
                    let truncated = total > rows.len() as u64;
                    Ok(broker_providers(booted_at, rows, truncated))
                }
                BrokerView::Usage | BrokerView::Denials => {
                    let response = responses
                        .first()
                        .ok_or_else(|| QueryError::upstream("the store answered nothing"))?;
                    let (rows, _) = wire::hits(response)?;
                    Ok(fit_limited(
                        rows,
                        broker.limit,
                        false,
                        scope.max_output_bytes,
                    ))
                }
            },
        }
    }
}

/// Fits rows fetched with one more than `limit` asked for.
///
/// OpenObserve's `total` is the number of hits returned, not a match count, so the extra row is the
/// only way to learn that the store held more than the caller asked for. `partial` is the store
/// saying so itself.
fn fit_limited(mut rows: Vec<Value>, limit: u32, partial: bool, max_output_bytes: usize) -> Value {
    let limit = limit as usize;
    let more = partial || rows.len() > limit;
    rows.truncate(limit);
    let total = if more { None } else { Some(rows.len() as u64) };
    fit_rows(rows, total, max_output_bytes)
}

/// The projected span skeleton of one trace.
///
/// Every column here is a non-optional field of OpenObserve's own span record, so the statement
/// cannot fail on a column a particular deployment never ingested. `events` is deliberately absent:
/// it is the JSON string a span's events are serialized into, and for dekopon that string carries
/// `agent.model.prompt` and `agent.model.answer` — the whole conversation.
fn trace_sql(stream: &str, trace_id: &str, limit: u32) -> String {
    format!(
        "SELECT trace_id, span_id, operation_name, service_name, span_kind, span_status, \
         start_time, end_time, duration FROM \"{stream}\" WHERE trace_id = {} \
         ORDER BY start_time ASC LIMIT {limit}",
        quote_literal(trace_id)
    )
}

fn sessions_sql(stream: &str, agent: &str) -> String {
    format!(
        "SELECT trace_id FROM \"{stream}\" WHERE operation_name = {} AND agent = {} \
         ORDER BY start_time DESC LIMIT {MAX_SESSIONS}",
        quote_literal(SESSION_SPAN),
        quote_literal(agent)
    )
}

/// The traces one person is on, by the broker's decisions about them.
///
/// The person is named only in the `WHERE`, so nobody's name is in the answer. The filter also
/// keeps the grouping to that one person's traces.
fn person_traces_sql(stream: &str, person: &str) -> String {
    format!(
        "SELECT trace_id, max(_timestamp) AS decided_at FROM \"{stream}\" \
         WHERE audit_event = 'broker.decision' AND principal = {} AND trace_id IS NOT NULL \
         GROUP BY trace_id ORDER BY decided_at DESC, trace_id ASC LIMIT {}",
        quote_literal(person),
        MAX_PERSON_TRACES + 1
    )
}

/// The session spans of those traces. A span is exported when it closes, so each one has finished.
fn finished_sessions_sql(stream: &str, traces: &[String]) -> String {
    let ids: Vec<String> = traces.iter().map(|id| quote_literal(id)).collect();
    format!(
        "SELECT trace_id, agent, conversation_id, conversation_thread, end_time FROM \"{stream}\" \
         WHERE operation_name = {} AND trace_id IN ({}) \
         ORDER BY end_time DESC, trace_id ASC LIMIT {}",
        quote_literal(SESSION_SPAN),
        ids.join(", "),
        MAX_PERSON_TRACES + 1
    )
}

/// The session spans of one conversation: the named id together with the named thread.
///
/// The thread is always compared. dekopon records an empty one for a message outside any thread, so
/// a channel named alone matches those messages and none of its threads.
fn conversation_sessions_sql(stream: &str, conversation: &str, thread: &str) -> String {
    format!(
        "SELECT trace_id, agent, start_time, end_time FROM \"{stream}\" \
         WHERE operation_name = {} AND conversation_id = {} AND conversation_thread = {} \
         ORDER BY end_time DESC, trace_id ASC LIMIT {}",
        quote_literal(SESSION_SPAN),
        quote_literal(conversation),
        quote_literal(thread),
        MAX_CONVERSATION_MESSAGES + 1
    )
}

/// The answer's part of `events`, cut in the store so that a prompt never leaves it.
///
/// The answer event comes after the prompt events, which can be hundreds of kilobytes. A turn that
/// recorded no answer gives null: without the `CASE`, `substr` from 0 would give the whole string.
fn answer_cut() -> String {
    let start = quote_literal(ANSWER_EVENT_START);
    format!(
        "CASE WHEN strpos(events, {start}) > 0 THEN substr(events, strpos(events, {start})) END"
    )
}

/// Every model turn of those messages, newest first, so that the limit drops the oldest.
///
/// A turn without an answer is a row too: the last turn of a message may be one, and the answer of
/// an earlier turn is not that message's final answer.
fn answers_sql(stream: &str, messages: &[Message]) -> String {
    let ids: Vec<String> = messages
        .iter()
        .map(|message| quote_literal(&message.trace_id))
        .collect();
    format!(
        "SELECT trace_id, start_time, {} AS answered FROM \"{stream}\" \
         WHERE operation_name = {} AND trace_id IN ({}) \
         ORDER BY start_time DESC LIMIT {}",
        answer_cut(),
        quote_literal(TURN_SPAN),
        ids.join(", "),
        MAX_CONVERSATION_TURNS + 1
    )
}

/// The turn aggregate, computed in the store rather than folded over rows.
///
/// `count` and the `sum`s are exact over every matching turn, not over a page of them, which is the
/// property a token total needs to be worth reading. `approx_percentile_cont` is DataFusion's, and
/// OpenObserve's own service-graph queries use it, so it is a function the deployed store has. The
/// `duration` column is a span's microseconds; the output shape is milliseconds, and the division
/// happens in the fold.
fn turns_sql(stream: &str, traces: &[String]) -> String {
    let ids: Vec<String> = traces.iter().map(|id| quote_literal(id)).collect();
    format!(
        "SELECT count(*) AS turns, \
         sum(TRY_CAST(usage_input_tokens AS BIGINT)) AS input_tokens, \
         sum(TRY_CAST(usage_cached_input_tokens AS BIGINT)) AS cached_input_tokens, \
         sum(TRY_CAST(usage_output_tokens AS BIGINT)) AS output_tokens, \
         sum(TRY_CAST(usage_reasoning_output_tokens AS BIGINT)) AS reasoning_output_tokens, \
         sum(TRY_CAST(usage_total_tokens AS BIGINT)) AS total_tokens, \
         approx_percentile_cont(duration, 0.5) AS p50, \
         approx_percentile_cont(duration, 0.95) AS p95 \
         FROM \"{stream}\" WHERE operation_name = {} AND trace_id IN ({}) LIMIT 1",
        quote_literal(TURN_SPAN),
        ids.join(", ")
    )
}

fn decisions_sql(stream: &str, agent: &str) -> String {
    format!(
        "SELECT capability_id, decision_allowed, decision_reason, count(*) AS calls \
         FROM \"{stream}\" WHERE audit_event = 'broker.decision' AND actor_id = {} \
         GROUP BY capability_id, decision_allowed, decision_reason ORDER BY calls DESC LIMIT {MAX_SESSIONS}",
        quote_literal(agent)
    )
}

fn boot_sql(stream: &str) -> String {
    format!(
        "SELECT _timestamp FROM \"{stream}\" WHERE event = 'broker_started' \
         ORDER BY _timestamp DESC LIMIT 2"
    )
}

/// Every provider the broker announced during the latest boot's bounded load interval.
///
/// The discriminator is `artifact_sha256 IS NOT NULL` rather than the record's message, because a
/// log record's body lands in a different column on different store versions while an attribute
/// folds to a stable column name. `path` is in the record and deliberately not in the projection.
fn loaded_providers_sql(stream: &str) -> String {
    format!(
        "SELECT provider, artifact_sha256, capabilities, command_words, command_export, compile_ms \
         FROM \"{stream}\" WHERE provider IS NOT NULL AND artifact_sha256 IS NOT NULL ORDER BY _timestamp ASC LIMIT 200"
    )
}

pub(crate) fn usage_sql(stream: &str, key: &str, limit: u32) -> String {
    format!(
        "SELECT {key} AS bucket, count(*) AS calls, \
         sum(CASE WHEN outcome = 'Succeeded' THEN 1 ELSE 0 END) AS succeeded, \
         approx_percentile_cont(duration_ms, 0.5) AS p50, \
         approx_percentile_cont(duration_ms, 0.95) AS p95 \
         FROM \"{stream}\" WHERE audit_event = 'broker.execution' AND {key} IS NOT NULL \
         GROUP BY bucket ORDER BY calls DESC LIMIT {limit}"
    )
}

fn denials_sql(stream: &str, limit: u32) -> String {
    format!(
        "SELECT capability_id, decision_reason, count(*) AS denials \
         FROM \"{stream}\" WHERE audit_event = 'broker.decision' AND decision_allowed = false \
         GROUP BY capability_id, decision_reason ORDER BY denials DESC LIMIT {limit}"
    )
}

/// The session spans that ended at or after `since_us`, newest first, ties in trace order, each
/// with its end and its trace.
///
/// A span's `end_time` is nanoseconds; the output is microseconds, the unit of every other
/// timestamp this provider emits.
fn ended_since(spans: &[Value], since_us: u64) -> Vec<(u64, &str, &Value)> {
    let mut sessions: Vec<(u64, &str, &Value)> = spans
        .iter()
        .filter_map(|span| {
            let trace_id = span.get("trace_id").and_then(Value::as_str)?;
            Some((number(span, "end_time") / 1_000, trace_id, span))
        })
        .filter(|(ended_at, _, _)| *ended_at >= since_us)
        .collect();
    sessions.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(right.1)));
    sessions
}

fn finished_sessions(spans: &[Value], since_us: u64) -> Vec<Value> {
    ended_since(spans, since_us)
        .into_iter()
        .map(|(ended_at, trace_id, span)| {
            json!({
                "traceId": trace_id,
                "agent": span.get("agent"),
                "endedAtUs": ended_at,
                "conversation": conversation_key(span),
            })
        })
        .collect()
}

/// One message handled in the named conversation.
struct Message {
    trace_id: String,
    agent: Option<String>,
    /// Nanoseconds, the unit the turns' `start_time` is in.
    started_ns: u64,
    ended_us: u64,
}

/// The messages finished since `since_us`, newest first, and whether the store held more.
fn conversation_messages(
    response: &Response,
    since_us: u64,
) -> Result<(Vec<Message>, bool), QueryError> {
    let (spans, _) = wire::hits(response)?;
    let mut messages: Vec<Message> = ended_since(&spans, since_us)
        .into_iter()
        .filter(|(_, trace_id, _)| is_trace_id(trace_id))
        .map(|(ended_us, trace_id, span)| Message {
            trace_id: trace_id.to_owned(),
            agent: span.get("agent").and_then(Value::as_str).map(str::to_owned),
            started_ns: number(span, "start_time"),
            ended_us,
        })
        .collect();
    let most = MAX_CONVERSATION_MESSAGES as usize;
    let more = messages.len() > most;
    messages.truncate(most);
    Ok((messages, more))
}

/// One row per message, and whether a message was left out because its turns were not all read.
///
/// Turns are ordered by when they started. The store keeps `model_turn` as text, in which turn 10
/// comes before turn 2.
fn conversation_answers(
    mut messages: Vec<Message>,
    turns: &[Value],
) -> Result<(Vec<Value>, bool), QueryError> {
    let mut turns: Vec<(u64, &Value)> = turns
        .iter()
        .map(|turn| (number(turn, "start_time"), turn))
        .collect();
    turns.sort_by_key(|(started_ns, _)| std::cmp::Reverse(*started_ns));
    // The turns that were not read started no later than this one, so only a message that started
    // after it has all of its own.
    let most = MAX_CONVERSATION_TURNS as usize;
    let unread = turns.get(most).map(|(started_ns, _)| *started_ns);
    if let Some(unread) = unread {
        messages.retain(|message| message.started_ns > unread);
    }
    let mut rows = Vec::with_capacity(messages.len());
    for message in messages {
        let mut answer = None;
        let mut calls = Vec::new();
        for (_, turn) in turns.iter().rev().filter(|(_, turn)| {
            turn.get("trace_id").and_then(Value::as_str) == Some(message.trace_id.as_str())
        }) {
            let (said, called) = recorded_answer(turn).map_err(|error| {
                QueryError::upstream(format!(
                    "an answer recorded in trace {} could not be read: {error}",
                    message.trace_id
                ))
            })?;
            answer = said;
            calls.extend(called);
        }
        rows.push(json!({
            "traceId": message.trace_id,
            "agent": message.agent,
            "endedAtUs": message.ended_us,
            "answer": answer,
            "toolCalls": calls,
        }));
    }
    Ok((rows, unread.is_some()))
}

/// One tool call as the answer event records it. Its `id` and `type` are not read.
#[derive(Deserialize)]
struct RecordedCall {
    function: RecordedFunction,
}

#[derive(Deserialize)]
struct RecordedFunction {
    name: String,
    /// What the model wrote, usually a JSON object as a string. Passed through as recorded.
    arguments: Value,
}

/// What one turn answered and the tools it called, from the cut [`answer_cut`] asked for.
fn recorded_answer(turn: &Value) -> Result<(Option<String>, Vec<Value>), serde_json::Error> {
    let Some(cut) = turn.get("answered").and_then(Value::as_str) else {
        return Ok((None, Vec::new()));
    };
    // The cut runs from the answer event to the end of the array it was in.
    let events: Vec<Value> = serde_json::from_str(&format!("[{cut}"))?;
    let mut answer = None;
    let mut calls = Vec::new();
    for event in events
        .iter()
        .filter(|event| event.get("name").and_then(Value::as_str) == Some(ANSWER_EVENT))
    {
        answer = event
            .get("answer")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(recorded) = event
            .get("tool_calls")
            .and_then(Value::as_str)
            .filter(|recorded| !recorded.is_empty())
        {
            for call in serde_json::from_str::<Vec<RecordedCall>>(recorded)? {
                calls.push(json!({
                    "name": call.function.name,
                    "arguments": call.function.arguments,
                }));
            }
        }
    }
    Ok((answer, calls))
}

/// A stable opaque key for one conversation, or `None` when the span recorded none.
///
/// The thread is part of it: many people's threads share one channel id. Neither is ever shown: on
/// some transports the id is a phone number.
fn conversation_key(span: &Value) -> Option<String> {
    let id = match span.get("conversation_id")? {
        Value::Null => return None,
        Value::String(id) if id.is_empty() => return None,
        Value::String(id) => id.clone(),
        other => other.to_string(),
    };
    let thread = span
        .get("conversation_thread")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let digest = Sha256::digest(format!("{id}\0{thread}").as_bytes());
    Some(
        digest
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

fn trace_ids(response: &Response, limit: u32) -> Result<Vec<String>, QueryError> {
    let (rows, _) = wire::hits(response)?;
    let mut unique = std::collections::HashSet::new();
    Ok(rows
        .iter()
        .filter_map(|row| row.get("trace_id").and_then(Value::as_str))
        .filter(|id| is_trace_id(id))
        .filter(|id| unique.insert((*id).to_owned()))
        .take(limit as usize)
        .map(str::to_owned)
        .collect())
}

fn is_trace_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn boot_timestamps(response: &Response) -> Result<Vec<u64>, QueryError> {
    let (rows, _) = wire::hits(response)?;
    Ok(rows
        .iter()
        .take(2)
        .filter_map(|row| row.get("_timestamp").and_then(Value::as_u64))
        .collect())
}

fn boot_timestamp(response: &Response) -> Result<Option<u64>, QueryError> {
    Ok(boot_timestamps(response)?.first().copied())
}

fn fold_decisions(rows: &[Value], folded: &mut AgentStats) {
    for row in rows {
        let calls = row.get("calls").and_then(Value::as_u64).unwrap_or(0);
        let allowed = row
            .get("decision_allowed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if allowed {
            let capability = row
                .get("capability_id")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            *folded
                .capabilities
                .entry(capability.to_owned())
                .or_insert(0) += calls;
        } else {
            let reason = row
                .get("decision_reason")
                .and_then(Value::as_str)
                .unwrap_or("policy-denied");
            *folded.denials.entry(reason.to_owned()).or_insert(0) += calls;
        }
    }
}

/// A store number, whatever JSON shape it arrived in.
///
/// DataFusion returns a `sum` over an all-null column as JSON `null`, an integer count as a number,
/// and an `approx_percentile_cont` as a float. All three mean "this many" to the shape, so all
/// three land as a `u64` and an absent one is zero.
fn number(row: &Value, key: &str) -> u64 {
    match row.get(key) {
        Some(Value::Number(number)) => number
            .as_u64()
            .or_else(|| number.as_f64().map(|value| value.max(0.0) as u64))
            .unwrap_or(0),
        Some(Value::String(text)) => text.parse().unwrap_or(0),
        _ => 0,
    }
}

/// Every column the planned statements name, for the projection test. The two for `openobserve sessions`
/// and the two for `openobserve answers` have tests of their own.
#[cfg(test)]
pub(crate) fn planned_columns() -> Vec<&'static str> {
    vec![
        "trace_id",
        "span_id",
        "operation_name",
        "service_name",
        "span_kind",
        "span_status",
        "start_time",
        "end_time",
        "duration",
        "agent",
        "usage_input_tokens",
        "usage_cached_input_tokens",
        "usage_output_tokens",
        "usage_reasoning_output_tokens",
        "usage_total_tokens",
        "capability_id",
        "decision_allowed",
        "decision_reason",
        "actor_id",
        "audit_event",
        "outcome",
        "duration_ms",
        "_timestamp",
        "event",
        "provider",
        "artifact_sha256",
        "capabilities",
        "command_words",
        "command_export",
        "compile_ms",
    ]
}

#[cfg(test)]
mod tests {
    use dekopon_otel_query_core::projection::{first_forbidden, is_forbidden};

    use super::{
        Message, answer_cut, answers_sql, boot_sql, conversation_key, conversation_sessions_sql,
        decisions_sql, denials_sql, finished_sessions_sql, loaded_providers_sql, person_traces_sql,
        planned_columns, sessions_sql, trace_sql, turns_sql, usage_sql,
    };

    /// The whole exclusion list, against every column any statement in this file names.
    ///
    /// This is the mechanized form of #250's "the projection lists columns, it never `SELECT *`s":
    /// a statement that grows a column fails here rather than shipping a leak.
    #[test]
    fn no_planned_statement_names_a_forbidden_column() {
        assert_eq!(first_forbidden(planned_columns()), None);
    }

    /// `events` is the string a span's events are serialized into, and for dekopon that string is
    /// the conversation. It must not appear in a projected statement.
    #[test]
    fn the_projected_statements_never_select_events_or_a_star() {
        let statements = [
            trace_sql("dekopon", "0af7651916cd43dd8448eb211c80319c", 50),
            sessions_sql("dekopon", "reviewer"),
            turns_sql("dekopon", &["0af7651916cd43dd8448eb211c80319c".to_owned()]),
            decisions_sql("dekopon", "reviewer"),
            boot_sql("dekopon"),
            loaded_providers_sql("dekopon"),
            usage_sql("dekopon", "provider", 50),
            denials_sql("dekopon", 50),
            person_traces_sql("dekopon", "alice"),
            finished_sessions_sql("dekopon", &["0af7651916cd43dd8448eb211c80319c".to_owned()]),
            conversation_sessions_sql("dekopon", "c0example", "1700000000.000100"),
        ];
        for statement in &statements {
            assert!(
                !statement.contains('*') || statement.contains("count(*)"),
                "{statement}"
            );
            assert!(!statement.contains("events"), "{statement}");
            assert!(!statement.contains("gen_ai"), "{statement}");
            assert!(!statement.contains("path"), "{statement}");
            assert!(statement.starts_with("SELECT "), "{statement}");
            assert!(!statement.contains(';'), "{statement}");
        }
    }

    fn forbidden(statement: &str) -> Vec<&str> {
        statement
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|word| is_forbidden(word))
            .collect()
    }

    /// `openobserve answers` reads `events` through the cut and in no other way, and compares the
    /// conversation without selecting it.
    #[test]
    fn conversation_answers_read_events_only_through_the_cut() {
        let sessions = conversation_sessions_sql("dekopon", "c0example", "");
        let (selected, compared) = sessions.split_once(" FROM ").expect("a FROM");
        assert_eq!(forbidden(selected), [""; 0]);
        assert_eq!(
            forbidden(compared),
            ["conversation_id", "conversation_thread"]
        );
        assert!(
            compared.contains("conversation_id = 'c0example' AND conversation_thread = ''"),
            "{sessions}"
        );

        let messages: Vec<Message> = (0..200)
            .map(|index| Message {
                trace_id: format!("{index:032x}"),
                agent: None,
                started_ns: 0,
                ended_us: 0,
            })
            .collect();
        let turns = answers_sql("dekopon", &messages);
        assert!(turns.len() < 16 * 1024, "{}", turns.len());
        let rest = turns.replace(&answer_cut(), "");
        assert_ne!(rest, turns);
        assert!(!rest.contains("events"), "{rest}");
        let (selected, _) = rest.split_once(" FROM ").expect("a FROM");
        assert_eq!(forbidden(selected), [""; 0]);
        assert_eq!(
            answer_cut(),
            r#"CASE WHEN strpos(events, '{"name":"agent.model.answer"') > 0 THEN substr(events, strpos(events, '{"name":"agent.model.answer"')) END"#
        );
    }

    /// The one read that may name a person compares the name and never selects it. The conversation
    /// columns are selected to derive the key.
    #[test]
    fn person_sessions_select_only_the_conversation_columns() {
        let traces = person_traces_sql("dekopon", "alice");
        assert_eq!(forbidden(&traces), ["principal"]);
        let (selected, _) = traces.split_once(" FROM ").expect("a FROM");
        assert_eq!(forbidden(selected), [""; 0]);
        assert!(traces.contains("principal = 'alice'"), "{traces}");

        let ids: Vec<String> = (0..200).map(|index| format!("{index:032x}")).collect();
        let sessions = finished_sessions_sql("dekopon", &ids);
        assert_eq!(
            forbidden(&sessions),
            ["conversation_id", "conversation_thread"]
        );
        assert!(sessions.len() < 16 * 1024, "{}", sessions.len());
    }

    /// Pinned, because a check that remembers a key across releases compares it to this one.
    #[test]
    fn a_conversation_key_is_stable_and_absent_when_none_was_recorded() {
        use serde_json::{Value, json};
        let key = |id: Value, thread: Value| {
            conversation_key(&json!({"conversation_id":id,"conversation_thread":thread}))
        };
        let none = json!("");
        assert_eq!(
            key(json!("abc"), none.clone()).as_deref(),
            Some("dc1114cd074914bd")
        );
        assert_eq!(
            key(json!("abc"), json!("1.2")).as_deref(),
            Some("6465c18e6a1e3421")
        );
        assert_eq!(
            key(json!("abc"), json!(null)),
            key(json!("abc"), none.clone())
        );
        assert_eq!(key(json!(42), none.clone()), key(json!("42"), none.clone()));
        assert_eq!(key(none.clone(), none.clone()), None);
        assert_eq!(key(json!(null), none), None);
        assert_eq!(conversation_key(&json!({})), None);
    }

    /// The agent id reaches the statement as a quoted literal and nothing else.
    #[test]
    fn an_agent_id_with_a_quote_cannot_close_the_literal() {
        let statement = sessions_sql("dekopon", "review'er");
        assert!(statement.contains("agent = 'review''er'"), "{statement}");
    }

    #[test]
    fn the_turn_aggregate_scopes_by_every_session_trace_id() {
        let statement = turns_sql(
            "dekopon",
            &[
                "0af7651916cd43dd8448eb211c80319c".to_owned(),
                "1bf7651916cd43dd8448eb211c80319d".to_owned(),
            ],
        );
        assert!(
            statement.contains(
                "trace_id IN ('0af7651916cd43dd8448eb211c80319c', '1bf7651916cd43dd8448eb211c80319d')"
            ),
            "{statement}"
        );
        assert!(
            statement.contains("operation_name = 'prompt.model_turn'"),
            "{statement}"
        );
        assert!(
            statement.contains("approx_percentile_cont(duration, 0.95)"),
            "{statement}"
        );
    }

    #[test]
    fn every_turn_usage_sum_accepts_strings_without_changing_the_aggregate() {
        let statement = turns_sql(
            "dekopon",
            &[
                "00000000000000000000000000000001".into(),
                "00000000000000000000000000000002".into(),
            ],
        );
        for alias in [
            "input_tokens",
            "cached_input_tokens",
            "output_tokens",
            "reasoning_output_tokens",
            "total_tokens",
        ] {
            assert!(statement.contains(&format!(
                "sum(TRY_CAST(usage_{alias} AS BIGINT)) AS {alias}"
            )));
        }
        assert_eq!(statement.matches("sum(").count(), 5);
        assert!(statement.starts_with("SELECT count(*) AS turns, "));
        assert!(statement.contains("approx_percentile_cont(duration, 0.5) AS p50"));
        assert!(statement.contains("approx_percentile_cont(duration, 0.95) AS p95"));
        assert!(statement.ends_with("FROM \"dekopon\" WHERE operation_name = 'prompt.model_turn' AND trace_id IN ('00000000000000000000000000000001', '00000000000000000000000000000002') LIMIT 1"));
    }

    /// 50 trace ids is the fan-in ceiling; the statement fits inside 16 KiB.
    #[test]
    fn the_widest_turn_statement_fits_inside_max_request_bytes() {
        let traces: Vec<String> = (0..50).map(|index| format!("{index:032x}")).collect();
        let statement = turns_sql("dekopon", &traces);
        assert!(statement.len() < 16 * 1024, "{}", statement.len());
    }

    #[test]
    fn the_broker_views_group_on_the_column_the_flag_named() {
        assert!(usage_sql("dekopon", "provider", 50).contains("SELECT provider AS bucket"));
        assert!(usage_sql("dekopon", "capability_id", 50).contains("GROUP BY bucket"));
        assert!(denials_sql("dekopon", 50).contains("decision_allowed = false"));
        assert!(
            loaded_providers_sql("dekopon")
                .contains("provider IS NOT NULL AND artifact_sha256 IS NOT NULL")
        );
    }
}
