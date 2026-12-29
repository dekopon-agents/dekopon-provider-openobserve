# Read a local OpenObserve trace

This example runs one broker and two console agents under your Unix account. It was tested
with `dekopon-brokerd` and `dekopon-console` 0.237.0 and 0.183.0.

Use a local OpenObserve at `http://127.0.0.1:5080` with a `dekopon` trace stream in the
`default` organization. Send at least one trace there first so the stream exists. Use a
dedicated search account, separate from ingestion, with read-only access where available.

## Start the broker

Start at the repository root with both Dekopon binaries, Rust with the
`wasm32-unknown-unknown` target and `wasm-tools` on your path. Build the component,
put the runtime files in a private directory and map the console to your UID.

```sh
cargo build --locked --release --target wasm32-unknown-unknown -p dekopon-openobserve-provider
run=$(mktemp -d /tmp/telemetry.XXXXXXXX)
wasm-tools component new target/wasm32-unknown-unknown/release/dekopon_openobserve_provider.wasm \
  -o "$run/openobserve-provider.wasm"
example=examples/agent-telemetry
cp "$example/agents.yaml" "$example/policies.cedar" "$run/"
sed "s/uid: 1000/uid: $(id -u)/" "$example/broker.yaml" > "$run/broker.yaml"
sed "s|/path/to|$run|" "$example/secret-map.yaml.example" > "$run/secret-map.yaml"
cd "$run" || exit
pwd
```

In this directory, replace `reader@example.com` in `secret-map.yaml` with the search account's
email. As the broker owner, create `reader-password` here with just its password (at least
16 bytes, no trailing newline). A made-up password works for the check alone.

```sh
chmod 600 reader-password broker.yaml secret-map.yaml agents.yaml policies.cedar openobserve-provider.wasm
dekopon-brokerd check --materialized broker.yaml &&
  dekopon-brokerd --config broker.yaml
```

## Read a trace

In a second terminal, change to the directory printed above. Use a trace ID from the last
hour, or keep the sample ID to check for a successful JSON response with an empty `rows` list.

```sh
dekopon-console run --config agents.yaml --socket "$PWD/broker.sock" \
  --subject drn:fauxlack:user:example:operator --agent telemetry-operator \
  'openobserve trace --since 1h 0af7651916cd43dd8448eb211c80319c'
```

Stop the broker with Ctrl-C and remove the temporary directory, including the password,
when finished.

## What the agents can read

The broker maps the example subject to `operator`. Any process under the mapped UID can
act as that operator. [The policy](policies.cedar) lets the operator use both
[console agents](agents.yaml).

- Only `telemetry-operator` gets `openobserve.search`. Its SQL can read every stream the
  account can access, including prompts and answers. This agent can also fetch traces,
  inspect usage and list providers.
- `reviewer` gets only `openobserve.agent-stats`. Cedar checks the calling agent, so the
  reviewer can name any agent with `--agent`. Grant this only where sharing stats is acceptable.

[The broker](broker.yaml) sets shared HTTP limits and overrides them per capability.
Stats can take three searches for sessions, turns and decisions. `openobserve providers`
can take two, one for the broker's last start and one for the providers loaded around it.
[The secret map](secret-map.yaml.example) matches those request counts and limits Basic
authentication to the loopback search endpoint, including its trace or log query string.

The broker enforces the host-wide `hostLimits.maxOutputBytes` default of 1 MiB, and the
plugin fits results to 64 KiB unless the caller asks for more with `--max-output-bytes`.
