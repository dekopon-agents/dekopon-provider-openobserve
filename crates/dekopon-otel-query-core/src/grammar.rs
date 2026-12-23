//! Pure command grammar: proposals grant no imports and carry no resolved clock window.
use clap::{Parser, Subcommand};
use serde_json::{Value, json};

use crate::fit::DEFAULT_MAX_OUTPUT_BYTES;
use crate::query::{BrokerView, Format, UsageGrouping};
use crate::window::{MAX_SEARCH_WINDOW_SECONDS, MAX_WINDOW_SECONDS, parse_since};

const SEARCH_EXAMPLES: &str = r#"Start by looking at the columns. A trace row is one span, a log row is one record:
  openobserve search --since 1h 'SELECT * FROM "dekopon" LIMIT 1'
  openobserve search --type logs --since 1h 'SELECT * FROM "dekopon" LIMIT 1'
Rows differ by operation_name, so add a WHERE to see one kind.

Slowest spans by name (duration is in microseconds):
  openobserve search --since 6h 'SELECT operation_name, count(*) AS spans, approx_percentile_cont(duration, 0.95) AS p95_us, max(duration) AS max_us FROM "dekopon" GROUP BY operation_name ORDER BY p95_us DESC LIMIT 20'

One trace's spans in order (start_time is in nanoseconds):
  openobserve search --since 1d --limit 500 "SELECT start_time, duration, operation_name, service_name, span_status FROM dekopon WHERE trace_id = '<TRACE-ID>' ORDER BY start_time"

The events column of a trace row holds prompts and answers and can be very large. Name the columns you need, or read part of it with substr(events, 1, 2000).
If the store refuses the SQL, the error quotes its reason, so fix the query and run it again."#;

/// Both command words share these actions. The broker passes only the action and its arguments.
#[derive(Debug, Parser)]
#[command(
    name = "openobserve",
    version,
    about = "Bounded OpenObserve telemetry reads",
    help_template = "{about}

{usage-heading} {usage}

Commands (maximum search requests per read):
  openobserve stats     One agent's sessions, turns and decisions in the last 5m (3)
  openobserve sessions  One person's finished sessions by time and agent (2)
  openobserve answers   An agent's answers and tool calls in one conversation (2)
  openobserve trace     One trace's spans without events or conversation text (1)
  openobserve search    Your own SQL over traces or logs, up to 7d back (1)
  broker providers      Providers loaded since the last broker boot (2)
  broker usage          Broker calls by provider or capability in the last 5m (1)
  broker denials        Refused calls by capability and reason in the last 5m (1)

Sessions, answers, trace and providers require --since (1s to 24h); search takes up to 7d.
Usage and denials cannot group by actor. Add --help to any command for details.
For example, run openobserve stats --agent reviewer

Options:
{options}"
)]
pub struct Commands {
    /// The requested action.
    #[command(subcommand)]
    pub action: Action,
}

/// Supported read actions.
#[derive(Debug, Subcommand)]
pub enum Action {
    /// Project one trace's spans without events or conversation text.
    Trace {
        /// 32-hexadecimal-character trace identifier.
        trace_id: String,
        /// Look back at most 24h (s, m, h, d).
        #[arg(long)]
        since: String,
        /// At most 500 spans.
        #[arg(long, default_value_t = 100, value_parser = dekopon_provider_sdk::clap::value_parser!(u32).range(1..=500))]
        limit: u32,
        /// json or table.
        #[arg(long, default_value = "json", value_parser = ["json", "table"])]
        format: String,
        /// Output fitting ceiling.
        #[arg(long, default_value_t = DEFAULT_MAX_OUTPUT_BYTES)]
        max_output_bytes: usize,
    },
    /// One agent's fixed five-minute statistics (openobserve.agent-stats).
    Stats {
        /// Agent identifier.
        #[arg(long)]
        agent: String,
        /// json or table.
        #[arg(long, default_value = "json", value_parser = ["json", "table"])]
        format: String,
        /// Output fitting ceiling.
        #[arg(long, default_value_t = DEFAULT_MAX_OUTPUT_BYTES)]
        max_output_bytes: usize,
    },
    /// One person's finished sessions, newest first, as trace id, agent, end time and conversation
    /// key.
    ///
    /// A session is one message handled to the end. Sessions are tied to a person by the broker's
    /// decision records in the same trace, so a session that asked the broker for nothing is not
    /// listed. Nor is one that started more than 6h before the --since window opened. conversation
    /// is an opaque key: sessions that share it belong to the same conversation, and null means the
    /// session recorded none. endedAtUs is microseconds since the Unix epoch.
    Sessions {
        /// The person, as the principal the broker's policy names them by.
        #[arg(long)]
        person: String,
        /// List sessions that ended at most this long ago, up to 24h (s, m, h, d).
        #[arg(long)]
        since: String,
        /// json or table.
        #[arg(long, default_value = "json", value_parser = ["json", "table"])]
        format: String,
        /// Output fitting ceiling.
        #[arg(long, default_value_t = DEFAULT_MAX_OUTPUT_BYTES)]
        max_output_bytes: usize,
    },
    /// What an agent answered in one conversation, newest first, and the tools it called to get
    /// there.
    ///
    /// One row per message handled: trace id, agent, end time, final answer, and every tool call in
    /// order with its arguments. Prompts and tool output are never returned. answer is null when
    /// the message's last model turn recorded none.
    ///
    /// A channel id alone does not return its threads. Many people's threads share one channel id,
    /// so name the thread too; without --thread only messages outside every thread are read.
    ///
    /// A message that started more than 6h before the --since window opened is not listed.
    /// endedAtUs is microseconds since the Unix epoch.
    Answers {
        /// The conversation's id as dekopon records it; on a threaded transport, the channel's.
        /// Capitals are read as lowercase, which is how ids are recorded.
        #[arg(long, allow_negative_numbers = true)]
        conversation: String,
        /// The thread within the conversation. Required to read a thread.
        #[arg(long, default_value = "", hide_default_value = true)]
        thread: String,
        /// Read messages finished at most this long ago, up to 24h (s, m, h, d).
        #[arg(long)]
        since: String,
        /// json or table; a table cuts every cell, the answer included, to 48 characters.
        #[arg(long, default_value = "json", value_parser = ["json", "table"])]
        format: String,
        /// Output fitting ceiling.
        #[arg(long, default_value_t = DEFAULT_MAX_OUTPUT_BYTES)]
        max_output_bytes: usize,
    },
    /// Run one SELECT or WITH query of your own over traces or logs.
    ///
    /// Name the stream in FROM; dekopon's telemetry is usually in "dekopon". --since sets the time
    /// range, so the SQL needs no time filter. When truncated is true there was more than you were
    /// given.
    #[command(after_help = SEARCH_EXAMPLES)]
    Search {
        /// One SELECT or WITH query, quoted as a single argument.
        sql: String,
        /// traces or logs.
        #[arg(long = "type", default_value = "traces", value_parser = ["traces", "logs"])]
        signal: String,
        /// Look back at most 7d (s, m, h, d).
        #[arg(long)]
        since: String,
        /// At most 500 rows, whatever LIMIT the SQL has.
        #[arg(long, default_value_t = 100, value_parser = dekopon_provider_sdk::clap::value_parser!(u32).range(1..=500))]
        limit: u32,
        /// json or table; a table cuts every cell to 48 characters.
        #[arg(long, default_value = "json", value_parser = ["json", "table"])]
        format: String,
        /// Output fitting ceiling.
        #[arg(long, default_value_t = DEFAULT_MAX_OUTPUT_BYTES)]
        max_output_bytes: usize,
    },
    /// Loaded providers since the last boot (row read, at most 24h).
    #[command(override_usage = "broker providers [OPTIONS] --since <SINCE>")]
    Providers {
        /// Look back at most 24h.
        #[arg(long)]
        since: String,
        /// json or table.
        #[arg(long, default_value = "json", value_parser = ["json", "table"])]
        format: String,
        /// Output fitting ceiling.
        #[arg(long, default_value_t = DEFAULT_MAX_OUTPUT_BYTES)]
        max_output_bytes: usize,
    },
    /// Calls grouped by provider or capability over a fixed five-minute window.
    #[command(override_usage = "broker usage [OPTIONS]")]
    Usage {
        /// Grouping key; per-agent grouping is not available.
        #[arg(long, default_value = "provider", value_parser = ["provider", "capability"])]
        by: String,
        /// At most 50 groups.
        #[arg(long, default_value_t = 20, value_parser = dekopon_provider_sdk::clap::value_parser!(u32).range(1..=50))]
        limit: u32,
        /// json or table.
        #[arg(long, default_value = "json", value_parser = ["json", "table"])]
        format: String,
        /// Output fitting ceiling.
        #[arg(long, default_value_t = DEFAULT_MAX_OUTPUT_BYTES)]
        max_output_bytes: usize,
    },
    /// Denials grouped by capability and reason over a fixed five-minute window.
    #[command(override_usage = "broker denials [OPTIONS]")]
    Denials {
        /// At most 50 groups.
        #[arg(long, default_value_t = 20, value_parser = dekopon_provider_sdk::clap::value_parser!(u32).range(1..=50))]
        limit: u32,
        /// json or table.
        #[arg(long, default_value = "json", value_parser = ["json", "table"])]
        format: String,
        /// Output fitting ceiling.
        #[arg(long, default_value_t = DEFAULT_MAX_OUTPUT_BYTES)]
        max_output_bytes: usize,
    },
}

/// Converts the parsed action to a capability suffix and closed JSON input.
///
/// # Errors
/// Refuses invalid duration or format before any authorization or request.
pub fn proposal(action: Action) -> Result<(&'static str, Value), String> {
    let (name, mut input, since, format, max_output_bytes) = match action {
        Action::Trace {
            trace_id,
            since,
            limit,
            format,
            max_output_bytes,
        } => (
            "trace",
            json!({"traceId": trace_id, "limit": limit}),
            Some(since),
            format,
            max_output_bytes,
        ),
        Action::Stats {
            agent,
            format,
            max_output_bytes,
        } => (
            "agent-stats",
            json!({"agent": agent}),
            None,
            format,
            max_output_bytes,
        ),
        Action::Sessions {
            person,
            since,
            format,
            max_output_bytes,
        } => (
            "person-sessions",
            json!({"person": person}),
            Some(since),
            format,
            max_output_bytes,
        ),
        Action::Answers {
            conversation,
            thread,
            since,
            format,
            max_output_bytes,
        } => (
            "conversation-answers",
            json!({"conversation": conversation, "thread": thread}),
            Some(since),
            format,
            max_output_bytes,
        ),
        Action::Search {
            sql,
            signal,
            since,
            limit,
            format,
            max_output_bytes,
        } => (
            "search",
            json!({"sql": sql, "signal": signal, "limit": limit}),
            Some(since),
            format,
            max_output_bytes,
        ),
        Action::Providers {
            since,
            format,
            max_output_bytes,
        } => (
            "broker-providers",
            json!({"view": BrokerView::Providers}),
            Some(since),
            format,
            max_output_bytes,
        ),
        Action::Usage {
            by,
            limit,
            format,
            max_output_bytes,
        } => (
            "broker-usage",
            json!({"view": BrokerView::Usage, "by": if by == "capability" { UsageGrouping::Capability } else { UsageGrouping::Provider }, "limit": limit}),
            None,
            format,
            max_output_bytes,
        ),
        Action::Denials {
            limit,
            format,
            max_output_bytes,
        } => (
            "broker-usage",
            json!({"view": BrokerView::Denials, "limit": limit}),
            None,
            format,
            max_output_bytes,
        ),
    };
    if let Some(since) = since {
        let maximum = if name == "search" {
            MAX_SEARCH_WINDOW_SECONDS
        } else {
            MAX_WINDOW_SECONDS
        };
        input["sinceSeconds"] =
            json!(parse_since(&since, maximum).map_err(|error| error.to_string())?);
    }
    input["format"] = json!(if format == "table" {
        Format::Table
    } else {
        Format::Json
    });
    input["maxOutputBytes"] = json!(max_output_bytes);
    Ok((name, input))
}
