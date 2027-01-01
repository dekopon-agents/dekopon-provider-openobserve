# Changelog

## [0.18.0] - 2027-01-01

### Changed

- **Breaking:** In `openobserve stats`, read the turn count from numeric `turns` instead of `sessions`. The `steps` object is unchanged.
- **Breaking:** `openobserve stats` renamed the `turns` object to `steps`. Scripts upgrading from 0.16.0 must read `steps.count` instead of `turns.count`.

## [0.17.0] - 2026-12-31

- Read Dekopon 0.259.0 turn spans and report model steps in OpenObserve stats (#49)

## [0.16.0] - 2026-12-30

- Guide readers from the OpenObserve release to a first trace in one README (#48)

## [0.15.0] - 2026-12-30

- Find the latest broker start by its broker.started log body (#47)

## [0.14.0] - 2026-12-29

- Run the telemetry example on the current broker (#46)

## [0.13.0] - 2026-12-29

- Fix openobserve stats token totals across model retries (#45)

## [0.12.0] - 2026-12-28

- Propagate OpenObserve cassette setup errors to replay tests (#44)

## [0.11.0] - 2026-12-26

- Release from main, without a pull request (#43)

### Removed

- **Breaking:** the `broker` command. Use `openobserve providers`, `openobserve usage` and `openobserve denials`. Capabilities and grants keep their names.

## [0.10.0] - 2026-12-23

### Added

- `openobserve search` runs one `SELECT` or `WITH` query of the caller's own over traces or logs, up to 7 days back. It has its own Medium-risk capability, `openobserve.search`, which reads any stream in the configured organization. Nothing can use it until the owner grants it.

## [0.9.0] - 2026-12-22

### Removed

- **Breaking:** the `agent` command. Use `openobserve stats`, `openobserve sessions` and `openobserve answers`. Capabilities and grants keep their names.

## [0.8.0] - 2026-12-15

### Added

- `agent sessions` lists one person's recently finished sessions.
- `agent answers` reads back one conversation's answers and tool calls.

## [0.7.0] - 2026-12-08

### Changed

- **Output schema.** `turns.succeeded` and `turns.failed` in agent statistics, and `total` and `omittedRows` in trace, usage and denial results over `--limit`, are now null instead of a number when the provider cannot know them.

### Fixed

- `--limit` reports truncation, so agents read the counts the provider reports instead of inferring them from truncated rows; the provider no longer claims turn outcomes.
- Bump serde_json to 1.0.157 to clear RUSTSEC-2026-0649, -0650 and -0659.

## [0.6.3] - 2026-12-06

- Update the SDK and test harness to Dekopon 0.106.0 and patched Wasmtime.

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

## [0.6.2] - 2026-11-23

### Fixed

- The agent-telemetry example uses a loopback endpoint and generic paths and text, so it no longer sends a Basic credential over plaintext to a named LAN host.

## [0.6.1] - 2026-10-25

### Fixed

- Agent statistics sum token usage correctly, explain store refusals and shared command aliases, and keep table output within its byte budget.

## [0.6.0] - 2026-10-08

### Added

- Synthetic cassette replay and fail-closed settings tests for native and real component execution.

### Changed

- Replace required owner url with baseUrl validated by SDK 0.38.0, preserving org, stream and path prefixes.
- Prepare v0.6.0 release metadata and document SDK 0.38.0 component build and test requirements.

## [0.5.1] - 2026-10-06

### Fixed

- Include the latest boot’s provider loads with a bounded lead window excluding the previous boot.
- Count broker execution outcome Succeeded in usage totals.

## [0.5.0] - 2026-10-06

### Changed

- Use the typed SDK 0.34.0 provider and stdio JSON/table output instead of manual WIT and the old HTTP facade.
- Fix agent and broker aggregate windows to five minutes, rejecting caller-supplied since values.
- Limit trace and broker-provider row reads to a 24-hour window.
- Bound unique session IDs to 50, turns to one row and aggregate groups to 50 with a default of 20.
- Remove per-actor usage grouping and actor_id from broker-denial groups.
- Clamp loaded-provider rows to the requested window and skip the second query for a future boot.
- Emit table results with exactly one terminal newline, matching JSON output.
- Show agent and broker command words in rendered action help and usage.

## [0.4.0] - 2026-09-23

### Changed

- Remove arbitrary SQL, raw predicates and caller-selected URL, organization and stream.
  The four remaining capabilities generate bounded queries using broker-owner settings
  supplied during invoke. Requires a broker with `dekopon:settings/config@0.1.0`.
- Do not echo upstream error bodies to the model; classify by status instead.

## [0.3.0] - 2026-09-20

### Changed

- Upgrade to provider SDK 0.18.0 and HTTP WIT 1.1.0; caller behavior is unchanged.
