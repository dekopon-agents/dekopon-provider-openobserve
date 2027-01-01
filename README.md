# OpenObserve for Dekopon

Lets a [Dekopon](https://github.com/dekopon-agents/dekopon) agent read your telemetry in
[OpenObserve](https://openobserve.ai): fetch a trace, see how an agent or the broker is doing, read
back what an agent answered in a conversation, or search with SQL. It only reads. The agent can't
choose the server and never sees the password.

## Try it

You need the newest `dekopon-brokerd` and `dekopon-console` on your path, and an OpenObserve at
`http://127.0.0.1:5080` that Dekopon already sends traces to, in the stream `dekopon` of the
organization `default`. The stream exists once its first trace has arrived.

In OpenObserve, make an account for this alone, not the one that sends telemetry, with read-only
access if your edition offers it. Use a one-line password of at least 16 bytes. Then:

```sh
git clone --depth 1 https://github.com/dekopon-agents/dekopon-provider-openobserve
cd dekopon-provider-openobserve/examples/agent-telemetry
run=$(mktemp -d /tmp/telemetry.XXXXXXXX)
curl -fsSL -o "$run/openobserve-provider.wasm" \
  https://github.com/dekopon-agents/dekopon-provider-openobserve/releases/latest/download/openobserve-provider.wasm
cp agents.yaml policies.cedar "$run/"
sed "s/uid: 1000/uid: $(id -u)/" broker.yaml > "$run/broker.yaml"
sed "s|/path/to|$run|" secret-map.yaml.example > "$run/secret-map.yaml"
cd "$run" && chmod 600 * && pwd
```

In `secret-map.yaml`, change `reader@example.com` to the account's email. The next command asks for
its password. The last one keeps running.

```sh
dekopon-brokerd --config broker.yaml secret set drn:secret:openobserve/search-password
dekopon-brokerd check --materialized broker.yaml
dekopon-brokerd --config broker.yaml
```

In a second terminal, go to the directory `pwd` printed and ask for a trace from the last hour. An id
the store doesn't have gives an empty `rows` list.

```sh
dekopon-console run --config agents.yaml --socket "$PWD/broker.sock" \
  --subject drn:fauxlack:user:example:operator --agent telemetry-operator \
  'openobserve trace --since 1h 0af7651916cd43dd8448eb211c80319c'
```

When you're done, press Ctrl-C in the first terminal and delete the directory. The password is in it.

## Use your own

Copy the grants from [`broker.yaml`](examples/agent-telemetry/broker.yaml),
[`policies.cedar`](examples/agent-telemetry/policies.cedar) and the
[secret map](examples/agent-telemetry/secret-map.yaml.example) into your broker's files, and
[install the plugin by its digest](https://dekopon-agents.github.io/providers/ship/#install).

For another server, change its address in `baseUrl`, `allowedHosts` and the secret map's
`destinations`. The secret map's `path` is `/api/<organization>/_search` after any path in `baseUrl`.
Over HTTPS, delete `allowPlaintextLoopback`. Over plain HTTP to another machine, keep it and add
`plaintextHosts: [openobserve.example.com]` under `http` in `broker.yaml`: the password then crosses the
network unencrypted. An HTTPS server on a private address also needs
`nonPublicHttps: [openobserve.example.com:443]` there, and one with a private
certificate authority needs `extraCABundles: [/absolute/path/ca.pem]` there.

`openobserve stats`, `sessions` and `answers` need traces from Dekopon 0.259.0 or newer.
`openobserve providers` needs 0.239.0 or newer.

## What it leaves open

- **`openobserve.search` reads every trace and log the account can in that organization.** The agent
  writes the SQL, and
  open-source OpenObserve doesn't limit an account to a stream, so `stream` doesn't either. That
  includes other people's prompts and answers. Grant it by name, to people who may read them all.
- **Three grants reach anybody.** Cedar can't compare a name in a command with the person asking, so
  `openobserve.agent-stats` covers every agent, `openobserve.person-sessions` every person and
  `openobserve.conversation-answers` every conversation.
- **Traces quote strangers.** What somebody wrote to one agent can steer the agent that reads it back.
- **In the example, any program running under your user account can act as the operator.**

## Licence

[MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), as you choose.

Report a security hole [privately, in the main repository](https://github.com/dekopon-agents/dekopon/security/advisories/new),
not in a public issue.
