// Grant `openobserve.search` separately because caller-written SQL can bypass column exclusions
// with `SELECT *` and read transcripts.

// OpenObserve stores `decision.allowed` as `decision_allowed`. `search` is not held to this list on
// purpose, because `SELECT *` would walk around it.
pub const FORBIDDEN_COLUMNS: &[&str] = &[
    "answer",
    "prompt",
    "transcript",
    "tool_calls",
    "script",
    "output",
    "body",
    "message",
    "principal",
    "subject",
    "channel",
    "conversation_id",
    "conversation_thread",
    "conversation_kind",
    "conversation_container",
    "transport",
    "via",
    "policy_ids",
    "policy_digest",
    "policy_revision",
    "decision_digest",
    "credential",
    "secret",
    "secret_sink",
    "path",
    "url_full",
    "server_address",
    "http_calls",
];

// A model's input and output messages are `gen_ai_` columns too, next to the token counts a
// projection wants.
pub const FORBIDDEN_PREFIXES: &[&str] = &["gen_ai_", "transcript_", "chat_", "credential_"];

#[must_use]
pub fn is_forbidden(column: &str) -> bool {
    let column = column.trim().to_ascii_lowercase();
    if matches!(
        column.as_str(),
        "gen_ai_usage_input_tokens"
            | "gen_ai_usage_cache_read_input_tokens"
            | "gen_ai_usage_output_tokens"
            | "gen_ai_usage_reasoning_output_tokens"
    ) {
        return false;
    }
    FORBIDDEN_COLUMNS.contains(&column.as_str())
        || FORBIDDEN_PREFIXES
            .iter()
            .any(|prefix| column.starts_with(prefix))
}

#[must_use]
pub fn first_forbidden<'a>(columns: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    columns.into_iter().find(|column| is_forbidden(column))
}

#[cfg(test)]
mod tests {
    use super::{first_forbidden, is_forbidden};

    #[test]
    fn the_families_that_carry_text_and_identity_are_refused() {
        for forbidden in [
            "answer",
            "Answer",
            "  prompt  ",
            "gen_ai_input_messages",
            "gen_ai_output_messages",
            "gen_ai_usage_note",
            "gen_ai_usage_input_tokens_extra",
            "policy_digest",
            "credential",
            "secret_sink",
            "path",
            "subject",
            "conversation_id",
            "conversation_thread",
            "http_calls",
        ] {
            assert!(is_forbidden(forbidden), "{forbidden} was allowed");
        }
    }

    #[test]
    fn the_columns_the_stats_views_need_stay_allowed() {
        for allowed in [
            "trace_id",
            "span_id",
            "operation_name",
            "service_name",
            "span_status",
            "duration",
            "agent",
            "actor_id",
            "actor_kind",
            "capability_id",
            "provider",
            "decision_allowed",
            "decision_reason",
            "outcome",
            "duration_ms",
            "gen_ai_usage_input_tokens",
            "gen_ai_usage_cache_read_input_tokens",
            "gen_ai_usage_output_tokens",
            "gen_ai_usage_reasoning_output_tokens",
            "usage_total_tokens",
            "step_number",
            "conversation_turns",
            "artifact_sha256",
            "capabilities",
            "command_words",
            "command_export",
            "compile_ms",
        ] {
            assert!(!is_forbidden(allowed), "{allowed} was refused");
        }
    }

    #[test]
    fn the_first_offender_is_named() {
        assert_eq!(
            first_forbidden(["trace_id", "duration", "credential", "subject"]),
            Some("credential")
        );
        assert_eq!(first_forbidden(["trace_id", "duration"]), None);
    }
}
