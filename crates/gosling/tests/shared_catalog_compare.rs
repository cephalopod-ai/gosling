//! Read-only comparison with the control-hooks model catalog. It changes nothing.
//!
//! The bundled catalog is compared with the documented provider limits, and each
//! subscription route with the limits recorded for that route. A limit above the
//! contract fails. A lower one is reported only. A
//! route without a record is unknown, so it is listed and not treated as a match.
//!
//! The catalog is read from a local checkout and is not copied here:
//!
//! ```text
//! CONTROL_HOOKS_CATALOG=/path/to/control-hooks/catalog/models.source.json \
//!   cargo test -p gosling --test shared_catalog_compare -- --nocapture
//! ```
//!
//! Without the variable only the comparison logic is tested.

use std::collections::{BTreeMap, HashMap};

use gosling::providers::chatgpt_codex::ChatGptCodexProvider;
use gosling::providers::xai_oauth::XaiOAuthProvider;
use gosling_providers::base::{ProviderDescriptor, ProviderMetadata};
use gosling_providers::canonical::CanonicalModelRegistry;
use serde::Deserialize;

const EFFORT_TIERS: &[&str] = &["-xhigh", "-high", "-medium", "-low"];

#[derive(Deserialize)]
struct Source {
    models: Vec<Record>,
}

#[derive(Clone, Deserialize)]
struct Record {
    id: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    roster: serde_json::Value,
    family: String,
    status: String,
    context_window: Option<usize>,
    max_output: Option<usize>,
    #[serde(default)]
    route_limits: HashMap<String, RouteLimit>,
}

#[derive(Clone, Deserialize)]
struct RouteLimit {
    context_window: usize,
    max_context_window: Option<usize>,
    max_output: Option<usize>,
    usable_percent: Option<usize>,
}

/// One Gosling provider: its limits by control-hooks model id.
struct Offer {
    name: &'static str,
    family: &'static str,
    route: Option<&'static str>,
    limits: BTreeMap<String, (usize, Option<usize>)>,
}

#[derive(Debug, Default, PartialEq)]
struct Report {
    above: Vec<String>,
    below: Vec<String>,
    unrecorded: Vec<String>,
    absent: Vec<String>,
}

fn compare(offers: &[Offer], records: &[Record]) -> Report {
    let mut report = Report::default();
    for offer in offers {
        for record in records {
            if record.status != "maintained" || record.family != offer.family {
                continue;
            }
            let label = format!("{}/{}", offer.name, record.id);
            let Some((context, output)) = offer.limits.get(&record.id) else {
                report.absent.push(label);
                continue;
            };
            let limit = offer.route.and_then(|r| record.route_limits.get(r));
            if offer.route.is_some() && limit.is_none() {
                report.unrecorded.push(label.clone());
            }
            let shared_context = limit.map_or(record.context_window, |l| {
                let window = l.max_context_window.unwrap_or(l.context_window);
                Some(window * l.usable_percent.unwrap_or(100) / 100)
            });
            let shared_output = limit.and_then(|l| l.max_output).or(record.max_output);
            for (field, ours, shared) in [
                ("context", Some(*context), shared_context),
                ("output", *output, shared_output),
            ] {
                let (Some(ours), Some(shared)) = (ours, shared) else {
                    continue;
                };
                let line = format!("{label} {field} {ours}, contract {shared}");
                match ours.cmp(&shared) {
                    std::cmp::Ordering::Greater => report.above.push(line),
                    std::cmp::Ordering::Less => report.below.push(line),
                    std::cmp::Ordering::Equal => {}
                }
            }
        }
    }
    report
}

/// The bundled catalog has one entry per model, without an effort tier.
fn bundled(
    name: &'static str,
    provider: &str,
    family: &'static str,
    records: &[Record],
) -> anyhow::Result<Offer> {
    let registry = CanonicalModelRegistry::bundled()?;
    let limits = records
        .iter()
        .filter(|record| record.family == family)
        .filter_map(|record| {
            let base = EFFORT_TIERS
                .iter()
                .find_map(|tier| record.id.strip_suffix(tier))
                .unwrap_or(&record.id);
            let model = registry
                .get_active(provider, &record.id)
                .or_else(|| registry.get_active(provider, base))?;
            Some((record.id.clone(), (model.limit.context, model.limit.output)))
        })
        .collect();
    Ok(Offer {
        name,
        family,
        route: None,
        limits,
    })
}

fn subscription(
    name: &'static str,
    family: &'static str,
    route: &'static str,
    metadata: ProviderMetadata,
) -> Offer {
    Offer {
        name,
        family,
        route: Some(route),
        limits: metadata
            .known_models
            .into_iter()
            .map(|model| (model.name, (model.context_limit, None)))
            .collect(),
    }
}

#[test]
fn each_provider_is_compared_with_the_contract_for_its_own_route() {
    let record = |id: &str| Record {
        id: id.to_string(),
        aliases: vec![],
        roster: serde_json::Value::Null,
        family: "f".to_string(),
        status: "maintained".to_string(),
        context_window: Some(100),
        max_output: Some(10),
        route_limits: HashMap::new(),
    };
    let mut capped = record("capped");
    capped.route_limits.insert(
        "cli".to_string(),
        RouteLimit {
            context_window: 30,
            max_context_window: Some(60),
            max_output: None,
            usable_percent: Some(50),
        },
    );
    let mut uncapped_output = record("uncapped-output");
    uncapped_output.max_output = None;
    let mut retired = record("retired");
    retired.status = "catalog_only".to_string();
    let offer = |name, route, limits: &[(&str, usize, usize)]| Offer {
        name,
        family: "f",
        route,
        limits: limits
            .iter()
            .map(|(id, context, output)| (id.to_string(), (*context, Some(*output))))
            .collect(),
    };

    let report = compare(
        &[
            offer(
                "api",
                None,
                &[("capped", 100, 20), ("uncapped-output", 80, 99)],
            ),
            offer(
                "cli",
                Some("cli"),
                &[("capped", 31, 10), ("uncapped-output", 100, 10)],
            ),
            offer("partial", None, &[("capped", 100, 10)]),
        ],
        &[capped, uncapped_output, retired],
    );
    let lines = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        report,
        Report {
            above: lines(&[
                "api/capped output 20, contract 10",
                "cli/capped context 31, contract 30",
            ]),
            below: lines(&["api/uncapped-output context 80, contract 100"]),
            unrecorded: lines(&["cli/uncapped-output"]),
            absent: lines(&["partial/uncapped-output"]),
        }
    );
}

#[test]
fn no_limit_exceeds_the_control_hooks_contract() -> anyhow::Result<()> {
    let Some(path) = std::env::var_os("CONTROL_HOOKS_CATALOG") else {
        return Ok(());
    };
    let records = serde_json::from_slice::<Source>(&std::fs::read(path)?)?.models;
    assert!(records.iter().any(|r| r.status == "maintained"));
    if let Some(path) = std::env::var_os("CONTROL_HOOKS_CASES") {
        let cases: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(path)?)?;
        assert!(!cases.is_empty());
        for case in &cases {
            let model = records
                .iter()
                .find(|m| m.status == "maintained" && case["id"] == m.id);
            if case["retired"] == true {
                assert!(model.is_none(), "retired model in roster: {case}");
                continue;
            }
            let model = model.unwrap();
            assert_eq!(
                model.roster["wire_id"].as_str().unwrap_or(&model.id),
                case["wire"].as_str().unwrap_or(&model.id)
            );
            if let Some(alias) = case["alias"].as_str() {
                assert!(model.aliases.iter().any(|a| a == alias));
            }
            let route = model.route_limits.get(case["route"].as_str().unwrap());
            let default = route.map(|r| r.context_window);
            let maximum = route.map(|r| r.max_context_window.unwrap_or(r.context_window));
            let usable = maximum.map(|n| n * route.unwrap().usable_percent.unwrap_or(100) / 100);
            let budget = case["budget"].as_u64().unwrap() as usize;
            assert_eq!(
                serde_json::json!([
                    model.context_window,
                    default,
                    maximum,
                    usable,
                    usable.map(|n| n.min(budget))
                ]),
                serde_json::json!([
                    case["provider"],
                    case["default"],
                    case["maximum"],
                    case["usable"],
                    case["effective"]
                ])
            );
        }
        println!("CONTROL_HOOKS_CASES_PASSED={}", cases.len());
    }
    let report = compare(
        &[
            bundled("anthropic", "anthropic", "anthropic", &records)?,
            bundled("openai", "openai", "openai", &records)?,
            bundled("google", "google", "google", &records)?,
            bundled("x-ai", "x-ai", "xai", &records)?,
            subscription(
                "chatgpt_codex",
                "openai",
                "codex",
                ChatGptCodexProvider::metadata(),
            ),
            subscription("xai_oauth", "xai", "grok", XaiOAuthProvider::metadata()),
        ],
        &records,
    );
    println!("{report:#?}");
    // SuperGrok offers 4.6, but its subscription window is still undocumented.
    // Review additions and remove this exception when the route gains evidence.
    assert_eq!(report.unrecorded, ["xai_oauth/grok-4.6"]);
    assert!(
        report.above.is_empty(),
        "above contract: {:?}",
        report.above
    );
    Ok(())
}
