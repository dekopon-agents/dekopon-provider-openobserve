use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::fit::fit_object;
use crate::query::Format;
use crate::table;
use crate::window::Window;

#[must_use]
pub fn format(value: Value, format: Format, max_bytes: usize) -> Value {
    match format {
        Format::Json => value,
        Format::Table => Value::String(table::render_fitted(value, max_bytes)),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Latency {
    pub p50: u64,
    pub p95: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tokens {
    pub input: u64,
    pub cached_input: u64,
    pub output: u64,
    pub reasoning_output: u64,
    // Whatever the provider called the total.
    pub total: u64,
}

#[derive(Clone, Debug, Default)]
pub struct AgentStats {
    pub steps: u64,
    // Always `None`: dekopon records a step's outcome only inside `events`, which this read never
    // opens, and the span's status is `Unset` for a success and most failures alike.
    pub succeeded: Option<u64>,
    pub failed: Option<u64>,
    pub latency: Latency,
    pub tokens: Tokens,
    pub turns: u64,
    pub capabilities: BTreeMap<String, u64>,
    pub denials: BTreeMap<String, u64>,
    pub truncated: bool,
}

#[must_use]
pub fn agent_stats(
    agent: &str,
    window: Window,
    stats: &AgentStats,
    max_output_bytes: usize,
) -> Value {
    let mut object = Map::new();
    object.insert("agent".to_owned(), json!(agent));
    object.insert("window".to_owned(), window.to_json());
    object.insert("turns".to_owned(), json!(stats.turns));
    object.insert(
        "steps".to_owned(),
        json!({
            "count": stats.steps,
            "succeeded": stats.succeeded,
            "failed": stats.failed,
            "durationMs": {"p50": stats.latency.p50, "p95": stats.latency.p95},
        }),
    );
    object.insert(
        "tokens".to_owned(),
        json!({
            "input": stats.tokens.input,
            "cachedInput": stats.tokens.cached_input,
            "output": stats.tokens.output,
            "reasoningOutput": stats.tokens.reasoning_output,
            "total": stats.tokens.total,
        }),
    );
    object.insert("capabilities".to_owned(), counts(&stats.capabilities));
    object.insert("denials".to_owned(), counts(&stats.denials));
    object.insert("maxOutputBytes".to_owned(), json!(max_output_bytes));
    let mut fitted = fit_object(object, "capabilities");
    if stats.truncated && fitted["truncated"] == Value::Bool(false) {
        fitted["truncated"] = Value::Bool(true);
    }
    fitted
}

#[must_use]
pub fn broker_providers(
    booted_at_us: Option<u64>,
    providers: Vec<Value>,
    truncated: bool,
) -> Value {
    json!({
        "bootedAtUs": booted_at_us,
        "providers": providers,
        "truncated": truncated,
    })
}

#[must_use]
pub fn counts(entries: &BTreeMap<String, u64>) -> Value {
    let mut object = Map::new();
    for (key, value) in entries {
        object.insert(key.clone(), json!(value));
    }
    Value::Object(object)
}

#[must_use]
pub fn percentile(sorted: &[u64], quantile: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (quantile * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{AgentStats, Latency, Tokens, agent_stats, broker_providers, format, percentile};
    use crate::query::Format;
    use crate::window::Window;

    #[test]
    fn both_formats_carry_the_truncation_marker() {
        let envelope = serde_json::json!({
            "rows": [{"duration_ms": 41}],
            "returned": 1,
            "total": 1873,
            "truncated": true,
            "omittedRows": 1872
        });
        let json = format(envelope.clone(), Format::Json, 65_536);
        assert_eq!(json["truncated"], true);
        assert_eq!(json["omittedRows"], 1872);
        // Row keys are the store's own, so a filter written against a SELECT keeps working.
        assert_eq!(json["rows"][0]["duration_ms"], 41);

        let rendered = format(envelope, Format::Table, 65_536);
        let text = rendered.as_str().expect("a table is a string");
        assert!(text.contains("duration_ms"), "{text}");
        assert!(text.contains("truncated, 1872 omitted"), "{text}");
    }

    fn window() -> Window {
        Window::ending_at(1_789_000_000_000_000, 86_400)
    }

    #[test]
    fn agent_stats_matches_the_documented_shape() {
        let mut capabilities = BTreeMap::new();
        capabilities.insert("gh.pull-request.read".to_owned(), 17);
        capabilities.insert("gh.pull-request.files".to_owned(), 12);
        let mut denials = BTreeMap::new();
        denials.insert("policy-denied".to_owned(), 1);

        let value = agent_stats(
            "reviewer",
            window(),
            &AgentStats {
                steps: 41,
                succeeded: Some(39),
                failed: Some(2),
                latency: Latency {
                    p50: 2_140,
                    p95: 9_800,
                },
                tokens: Tokens {
                    input: 183_220,
                    cached_input: 121_004,
                    output: 22_410,
                    reasoning_output: 0,
                    total: 205_630,
                },
                turns: 6,
                capabilities,
                denials,
                truncated: false,
            },
            64 * 1024,
        );

        assert_eq!(value["agent"], "reviewer");
        assert_eq!(value["window"]["sinceUs"], 1_788_913_600_000_000_u64);
        assert_eq!(value["window"]["untilUs"], 1_789_000_000_000_000_u64);
        assert_eq!(value["turns"], 6);
        assert!(value.get("sessions").is_none());
        assert_eq!(value["steps"]["count"], 41);
        assert_eq!(value["steps"]["succeeded"], 39);
        assert_eq!(value["steps"]["failed"], 2);

        let unmeasured = agent_stats(
            "reviewer",
            window(),
            &AgentStats {
                steps: 41,
                ..AgentStats::default()
            },
            64 * 1024,
        );
        assert_eq!(unmeasured["steps"]["count"], 41);
        assert!(unmeasured["steps"]["succeeded"].is_null());
        assert!(unmeasured["steps"]["failed"].is_null());
        assert_eq!(value["steps"]["durationMs"]["p50"], 2_140);
        assert_eq!(value["steps"]["durationMs"]["p95"], 9_800);
        assert_eq!(value["tokens"]["input"], 183_220);
        assert_eq!(value["tokens"]["cachedInput"], 121_004);
        assert_eq!(value["tokens"]["reasoningOutput"], 0);
        assert_eq!(value["tokens"]["total"], 205_630);
        assert_eq!(value["capabilities"]["gh.pull-request.read"], 17);
        assert_eq!(value["denials"]["policy-denied"], 1);
        assert_eq!(value["truncated"], false);
        assert!(value.get("maxOutputBytes").is_none());
        for key in value.as_object().expect("an object").keys() {
            assert!(!key.contains('_'), "{key} is snake_case");
        }
    }

    #[test]
    fn a_truncated_fold_is_reported_even_when_the_object_fits() {
        let value = agent_stats(
            "reviewer",
            window(),
            &AgentStats {
                turns: 200,
                truncated: true,
                ..AgentStats::default()
            },
            64 * 1024,
        );
        assert_eq!(value["truncated"], true);
        assert_eq!(value["turns"], 200);
    }

    #[test]
    fn nearest_rank_percentiles_are_the_numbers_the_store_actually_holds() {
        let sorted = [10_u64, 20, 30, 40, 50, 60, 70, 80, 90, 100];
        assert_eq!(percentile(&sorted, 0.5), 50);
        assert_eq!(percentile(&sorted, 0.95), 100);
        assert_eq!(percentile(&[7], 0.5), 7);
        assert_eq!(percentile(&[7], 0.95), 7);
        assert_eq!(percentile(&[], 0.5), 0);
    }

    #[test]
    fn broker_providers_reports_an_absent_boot_as_null() {
        let value = broker_providers(None, Vec::new(), false);
        assert!(value["bootedAtUs"].is_null());
        assert_eq!(value["providers"].as_array().expect("an array").len(), 0);
        assert_eq!(value["truncated"], false);
    }
}
