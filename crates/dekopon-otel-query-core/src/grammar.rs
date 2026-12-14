//! Pure command grammar: proposals grant no imports and carry no resolved clock window.
use clap::{Parser, Subcommand};
use serde_json::{Value, json};

use crate::fit::DEFAULT_MAX_OUTPUT_BYTES;
use crate::query::{BrokerView, Format, UsageGrouping};
use crate::window::parse_since;

/// The three disjoint command actions (the broker does not pass the command word).
#[derive(Debug, Parser)]
#[command(
    name = "openobserve",
    version,
    about = "Bounded OpenObserve telemetry reads",
    long_about = "Three words share this action grammar: openobserve trace --since <DURATION> <TRACE-ID>; agent stats --agent <ID>; agent sessions --person <PRINCIPAL> --since <DURATION>; agent answers --conversation <ID> [--thread <THREAD>] --since <DURATION>; broker providers --since <DURATION>; broker usage [--by provider|capability]; broker denials. Only trace, sessions, answers and providers take --since (up to 24h). Stats, usage and denials use a fixed five-minute window. Per-actor grouping is not available."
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
    /// One agent's fixed five-minute statistics.
    #[command(
        override_usage = "agent stats [OPTIONS] --agent <AGENT>",
        about = "One agent's fixed five-minute statistics. Both agent stats and openobserve stats run openobserve.agent-stats; retrying the other spelling runs the same capability."
    )]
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
    #[command(override_usage = "agent sessions [OPTIONS] --person <PERSON> --since <SINCE>")]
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
    #[command(
        override_usage = "agent answers [OPTIONS] --conversation <CONVERSATION> --since <SINCE>"
    )]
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
        input["sinceSeconds"] = json!(parse_since(&since).map_err(|error| error.to_string())?);
    }
    input["format"] = json!(if format == "table" {
        Format::Table
    } else {
        Format::Json
    });
    input["maxOutputBytes"] = json!(max_output_bytes);
    Ok((name, input))
}
