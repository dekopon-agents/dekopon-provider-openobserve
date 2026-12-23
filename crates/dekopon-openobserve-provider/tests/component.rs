//! Real component ABI and manifest conformance. No live store is contacted.
use dekopon_openobserve_provider::OpenObserveProvider;
use dekopon_provider_sdk::provider;
use dekopon_provider_sdk_testkit::conformance;

#[test]
fn real_component_conforms_to_typed_sdk_manifest_and_imports() {
    let component = std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .expect("DEKOPON_PROVIDER_COMPONENT must name the freshly built component");
    conformance::<OpenObserveProvider>(component).expect("typed imports, manifest, help, no WASI");
}

#[test]
fn manifest_fixture_matches_the_typed_manifest() {
    let generated = format!(
        "{}\n",
        serde_json::to_string_pretty(&provider::manifest::<OpenObserveProvider>().unwrap())
            .unwrap()
    );
    assert_eq!(generated, include_str!("fixtures/manifest.json"));
}

#[test]
fn two_words_and_seven_closed_reads_of_which_answers_and_search_are_medium_risk() {
    let manifest = provider::manifest::<OpenObserveProvider>().expect("typed manifest");
    assert_eq!(manifest.command_words, ["openobserve", "broker"]);
    assert_eq!(manifest.capabilities.len(), 7);
    for capability in manifest.capabilities {
        assert_eq!(
            capability.effect,
            dekopon_provider_sdk::EffectKind::ReadOnly
        );
        let search = capability.id.as_str() == "openobserve.search";
        let risk = if search || capability.id.as_str() == "openobserve.conversation-answers" {
            dekopon_provider_sdk::RiskLevel::Medium
        } else {
            dekopon_provider_sdk::RiskLevel::Low
        };
        assert_eq!(capability.risk, risk);
        assert_eq!(capability.input_schema["additionalProperties"], false);
        for forbidden in ["url", "baseUrl", "endpoint", "org", "stream"] {
            assert!(
                capability.input_schema["properties"]
                    .get(forbidden)
                    .is_none()
            );
        }
        assert_eq!(
            capability.input_schema["properties"].get("sql").is_some(),
            search
        );
        if [
            "openobserve.trace",
            "openobserve.person-sessions",
            "openobserve.conversation-answers",
            "openobserve.broker-providers",
        ]
        .contains(&capability.id.as_str())
        {
            assert_eq!(
                capability.input_schema["properties"]["sinceSeconds"]["maximum"],
                86400
            );
        } else if search {
            assert_eq!(
                capability.input_schema["properties"]["sinceSeconds"]["maximum"],
                604_800
            );
        } else {
            assert!(
                capability.input_schema["properties"]
                    .get("sinceSeconds")
                    .is_none()
            );
        }
    }
}
