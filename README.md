# dekopon-provider-openobserve

A bounded, read-only OpenObserve telemetry provider for Dekopon. The agent cannot choose the
endpoint or organization, and only `openobserve.search` lets it write SQL and name a stream. The broker owner supplies one endpoint through
`providerSettings.openobserve` and grants individual capabilities with HTTP constraints and a
destination-bound search credential. This protects **agent-authored requests**; an OSS OpenObserve account
is not a stream-level RBAC boundary against a compromised provider or direct access to the store.

## Owner setup

This release requires Dekopon v0.239.0 or later. `openobserve providers` finds the latest
broker start by matching `broker.started` in the OpenObserve log column `body`.

The broker supplies settings through the `dekopon:settings/config@0.1.0` import. Settings are
available only during authorized `invoke`, never in `describe` or `run-command`:

```yaml
providerSettings:
  openobserve:
    baseUrl: https://openobserve.openobserve.svc.cluster.local:5080/openobserve
    org: default
    stream: dekopon
```

`baseUrl`, `org`, and `stream` are required; there is no default base. Rename the previous
owner `url` key to `baseUrl` when re-pinning this component. Invalid bases (including userinfo,
query, fragment, and non-HTTP schemes) fail before HTTP. Configured path prefixes are preserved.

These are nonsecret settings, not a capability grant. The owner must separately allow the exact
HTTPS authority, `POST` to `/openobserve/api/default/_search`, an appropriate request/response
budget, and a broker-injected `Basic` header bound to that destination (a legacy
`bearerToken` binding with `scheme: Basic` and a vault-supplied base64 `username:password`).
The native HTTP host
checks DNS addresses and pins resolution; if the address is non-public, the owner must separately
configure `http.nonPublicHttps`. Private CA trust is separately configured with
`http.extraCABundles`. Neither setting widens the capability's destination grant.

Only one owner-configured endpoint is supported. The provider validates the configured URL,
organization and stream before making a request and refuses any caller-supplied `url`, `org`, or
`stream`, including direct capability calls. HTTP transport errors are classified without echoing
host messages. Upstream error bodies are not shown to the model, except that `openobserve.search`
quotes up to 1,000 characters of the store's reason so the agent can fix its query.

For `openobserve stats`, use Dekopon revision `4cf95c5a0` (after 0.132.0) or later.
It records turn durations on `prompt.model_turn` and token counts on `model.complete`
using the OpenTelemetry GenAI usage names and `usage.total_tokens`. Each attempt contributes
the usage it reports, including retries. Cached input counts cache reads only.

## Capabilities and commands

| Capability | Command | Maximum `_search` calls |
|---|---|---:|
| `openobserve.trace` | `openobserve trace --since 1h <TRACE-ID>` | 1 |
| `openobserve.agent-stats` | `openobserve stats --agent <ID>` | 3 |
| `openobserve.person-sessions` | `openobserve sessions --person <PRINCIPAL> --since 1h` | 2 |
| `openobserve.conversation-answers` | `openobserve answers --conversation <ID> --thread <THREAD> --since 1h` | 2 |
| `openobserve.broker-providers` | `openobserve providers --since 1d` | 2 |
| `openobserve.broker-usage` | `openobserve usage --by capability`, `openobserve denials` | 1 |
| `openobserve.search` | `openobserve search --since 6h 'SELECT ...'` | 1 |

The first six return explicitly projected fields, not policy IDs, credential names or paths. Of
those, only `openobserve.conversation-answers` returns conversation text or reads span events, and it
is Medium risk; the other five are Low.

**`openobserve.search` runs the caller's own SQL, so granting it is a separate, wider decision.** It
is Medium risk. A grant reads every trace and log stream the injected credential can read in the
configured organization, prompts, answers, tool output and names included. The configured `stream`
does not limit it. The provider does not decide who may use it: name the principals in the broker's
Cedar policy, and do not grant it where the other six are enough. It takes one `SELECT` or `WITH`
statement of at most 8,192 bytes, `--type traces|logs`, `--since` up to 7 days and `--limit` up to
500, which holds whatever `LIMIT` the SQL has. `truncated` is also true when the store reports a partial
answer. Suggested constraints: `maxRequests: 1`, `maxRequestBytes: 32768`,
`maxResponseBytes: 4194304`, `timeoutMs: 30000`. `openobserve search --help` has worked examples.

`openobserve sessions` lists one person's finished sessions, newest first, as `traceId`, `agent`,
`endedAtUs` and `conversation`. It has its own capability because it is the one read that finds
sessions by who was talking: the caller names a person by their broker principal, Cedar cannot
compare that name against the caller, and so a grant can name any person. The answer repeats no name,
and `conversation` is a hash that only tells which sessions belong together; two threads in one
channel are two conversations. A session is tied to a person by the broker's decision records in the same trace, so one that asked the broker for nothing
is not listed, and neither is one that started more than six hours before the `--since` window
opened. Reading again gives the same output until a session finishes or leaves the window. At most
200 of the person's traces are read; past that `truncated` is true.

`openobserve answers` reads back what an agent answered in one conversation: for each message handled,
newest first, `traceId`, `agent`, `endedAtUs`, the final `answer`, and `toolCalls` in order, each
with its `name` and its `arguments` as the model wrote them. Prompts and tool output are never
returned; the query asks the store for the answer's part of a turn only. `answer` is null when the
message's last model turn recorded none. The grant is a grant to read any conversation the caller can
name, because Cedar cannot compare the name against the caller.

Name the conversation by its recorded id. **A channel id alone does not return its threads**: many
people's threads share it, so name the thread too with `--thread`. Without it only messages outside
every thread are read. Ids are compared in lowercase, which is how they are recorded. As with
`openobserve sessions`, a message that started more than six hours before the window opened is not listed.
One read takes the newest 200 messages and their newest 1,000 model turns; past either, `truncated`
is true, and a message whose turns were not all read is left out. `--format table` cuts every cell to
48 characters, so use JSON to read an answer whole.

Trace, session, answer and provider row reads accept `--since` (1 second through 24 hours), and search up to 7 days; all fixed aggregate
queries use exactly five minutes measured against one clock read per authorized invoke. This
short slice does not guarantee a memory bound under an ingestion spike. All commands accept
`--format json|table` and `--max-output-bytes`; trace has `--limit` (1–500), and usage/denials
have `--limit` (1–50, default 20). Per-actor usage grouping is removed; denials no longer group
by actor. JSON is the default and
contains `rows`, `returned`, `total`, `truncated` and `omittedRows`. When the store holds more
rows than `--limit` (trace, search, usage, denials), `truncated` is true and `total` and `omittedRows`
are null, because OpenObserve does not count past the limit. `openobserve stats` returns a statistics
object whose `turns.succeeded` and `turns.failed` are null: the turn outcome is never read. Command proposals carry only relative seconds. The broker's clock is read once
at invocation to form an absolute OpenObserve microsecond window. Results are fitted under the
provider output ceiling, while the broker's `maxOutputBytes` is the authoritative cap.

The `dekopon-otel-query-core` crate owns the bounded grammar and output format; the Wasm component
owns OpenObserve `_search` request planning. The provider never sets an Authorization header: the
native broker HTTP host injects the bound credential. Rows and upstream responses are untrusted.

## Build and validation

```sh
cargo fmt --all --check
../provider-workflows/build.sh
wasm-tools component wit openobserve-provider.wasm
DEKOPON_PROVIDER_COMPONENT="$PWD/openobserve-provider.wasm" cargo test --locked --workspace
```

The generated component uses the SDK 0.106.0 typed `provider@0.4.0` export and stdio streams,
with HTTP, wall clock and settings imports. Inspect `wasm-tools component wit` for their actual
SDK-declared versions; no repository-owned WIT mirror or WASI import is used. The shared build
script must run before tests: component conformance and cassette replay require
`DEKOPON_PROVIDER_COMPONENT` to name the freshly built component.
The release workflow publishes the Wasm, its SHA256 sidecar and a CycloneDX SBOM, and marks
non-prerelease releases latest. See [RELEASE.md](RELEASE.md) for checksum, attestation and OCI
single-layer verification. Pin the OCI **manifest** digest in the provider set, not a floating tag
or the Wasm layer digest.
