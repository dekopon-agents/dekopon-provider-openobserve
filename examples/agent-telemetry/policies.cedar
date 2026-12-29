// The console needs permission to open a session before it can request a capability.
@id("operator-may-use-telemetry-operator")
permit(principal == Dekopon::Principal::"operator",
       action == Dekopon::Action::"agent.prompt",
       resource == Dekopon::Agent::"telemetry-operator")
when { context.via == "console" };

@id("operator-may-use-reviewer")
permit(principal == Dekopon::Principal::"operator",
       action == Dekopon::Action::"agent.prompt",
       resource == Dekopon::Agent::"reviewer")
when { context.via == "console" };

@id("operator-may-search-the-store")
permit(principal == Dekopon::Principal::"operator",
       action == Dekopon::Action::"openobserve.search",
       resource == Dekopon::Provider::"openobserve")
when { context has agent && context.agent == "telemetry-operator" };

@id("operator-may-fetch-a-trace")
permit(principal == Dekopon::Principal::"operator",
       action == Dekopon::Action::"openobserve.trace",
       resource == Dekopon::Provider::"openobserve")
when { context has agent && context.agent == "telemetry-operator" };

@id("operator-may-read-the-fleet-view")
permit(principal == Dekopon::Principal::"operator",
       action == Dekopon::Action::"openobserve.broker-usage",
       resource == Dekopon::Provider::"openobserve")
when { context has agent && context.agent == "telemetry-operator" };

@id("operator-may-list-loaded-providers")
permit(principal == Dekopon::Principal::"operator",
       action == Dekopon::Action::"openobserve.broker-providers",
       resource == Dekopon::Provider::"openobserve")
when { context has agent && context.agent == "telemetry-operator" };

// The --agent flag can name any agent, even in a reviewer session.
@id("reviewer-may-read-agent-stats")
permit(principal == Dekopon::Principal::"operator",
       action == Dekopon::Action::"openobserve.agent-stats",
       resource == Dekopon::Provider::"openobserve")
when { context has agent && context.agent == "reviewer" };
