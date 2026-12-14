use gosling_sdk_types::custom_requests::SourceEntry;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

pub(super) const MAX_SEARCH_LIMIT: usize = 20;

pub struct SkillSearchMatch<'a> {
    pub skill: &'a SourceEntry,
    pub score: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum MatchStatus {
    Matched,
    Ambiguous,
    Abstained,
}

pub(super) struct SkillStage<'a> {
    pub intent: &'a str,
    pub status: MatchStatus,
    pub matches: Vec<SkillSearchMatch<'a>>,
}

#[derive(Default)]
pub(super) struct Workflow<'a> {
    pub stages: Vec<&'a str>,
    // A standalone exclusion applies to the request, a suffix only to its stage.
    pub excluded: Vec<(Option<usize>, &'a str)>,
}

// Require whitespace after a sentence-ending dot to keep names such as Node.js intact.
static SENTENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[.!?]\s+|\n").unwrap());
static STEP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i);|→|->|(?:,\s*|\s+)(?:and\s+)?(?:then|followed\s+by|after\s+that|finally|next)\s+",
    )
    .unwrap()
});
static JOIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i),\s*(?:(?:and|but)\s+)?|\s+(?:and|but)\s+").unwrap());
static NEGATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|\s+)(?:without|do\s+not|don['’]t|no|not|never|skip|avoid|instead\s+of|rather\s+than)\s+").unwrap()
});
static UNCLEAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:or|maybe|whether|unless|if)\b").unwrap());

/// Recognize a leading request without treating the subject in “plan repairs” as an action.
fn leading_action(text: &str) -> Option<String> {
    let mut words = text.split_whitespace().map(|word| {
        word.trim_end_matches(['.', '!', '?', ','])
            .to_ascii_lowercase()
    });
    let word = words.find(|s| {
        !matches!(
            s.as_str(),
            "then" | "please" | "finally" | "next" | "just" | "only"
        )
    })?;
    match word.as_str() {
        "review" | "audit" | "check" | "inspect" | "plan" | "design" | "research" | "explore"
        | "investigate" | "analyze" | "repair" | "fix" | "edit" | "patch" | "implement"
        | "write" | "test" | "verify" | "validate" | "build" | "deploy" | "read" | "document"
        | "report" | "summarize" => Some(word),
        _ => None,
    }
}

impl<'a> Workflow<'a> {
    fn add_clause(&mut self, clause: &'a str) {
        let clause = clause.trim().trim_end_matches(['.', '!', '?']);
        let (positive, negative) = NEGATION
            .find(clause)
            .map_or((clause, ""), |marker| clause.split_at(marker.start()));
        if !negative.is_empty() {
            self.excluded.push((
                (!positive.is_empty()).then_some(self.stages.len()),
                negative.trim(),
            ));
        }
        if !positive.is_empty() {
            self.stages.push(positive);
        }
    }

    pub fn parse(query: &'a str) -> Self {
        let mut request = Self::default();
        for sentence in SENTENCE.split(query) {
            // A condition can govern a whole chain, including “if needed, then …”.
            if UNCLEAR.is_match(sentence) {
                request.add_clause(sentence);
            } else {
                for step in STEP.split(sentence) {
                    request.add_step(step);
                    if request.oversized() {
                        return request;
                    }
                }
            }
            if request.oversized() {
                break;
            }
        }
        request
    }

    fn add_step(&mut self, sentence: &'a str) {
        let mut start = 0;
        let mut negation = NEGATION.find(sentence);
        for join in JOIN.find_iter(sentence) {
            let (_, rest) = sentence.split_at(join.end());
            if leading_action(rest).is_none() {
                continue;
            }
            if negation.is_some_and(|m| m.start() < join.start()) {
                if !join
                    .as_str()
                    .trim_start_matches(',')
                    .trim()
                    .eq_ignore_ascii_case("but")
                {
                    continue;
                }
                negation = NEGATION.find_at(sentence, join.end());
            }
            let (prefix, _) = sentence.split_at(join.start());
            self.add_clause(prefix.split_at(start).1);
            if self.oversized() {
                return;
            }
            start = join.end();
        }
        self.add_clause(sentence.split_at(start).1);
    }

    pub fn oversized(&self) -> bool {
        self.stages.len() > MAX_SEARCH_LIMIT || self.excluded.len() > MAX_SEARCH_LIMIT
    }

    pub fn search<'b>(&'b self, skills: &'b [SourceEntry], limit: usize) -> Vec<SkillStage<'b>> {
        // Leave room for each requested instance, including a repeat with a new subject.
        let per_stage = limit.min(MAX_SEARCH_LIMIT / self.stages.len().max(1));
        self.stages
            .iter()
            .enumerate()
            .map(|(index, &intent)| {
                let excluded: Vec<_> = self
                    .excluded
                    .iter()
                    .filter(|(stage, _)| stage.is_none_or(|i| i == index))
                    .flat_map(|(_, text)| Exclusion::parse(text))
                    .collect();
                let mut matches = candidates(skills, intent, &excluded);
                let status = match matches.as_slice() {
                    [] => MatchStatus::Abstained,
                    [best, rest @ ..] if rest.iter().any(|other| competing(best, other)) => {
                        MatchStatus::Ambiguous
                    }
                    _ => MatchStatus::Matched,
                };
                matches.truncate(per_stage);
                SkillStage {
                    intent,
                    status,
                    matches,
                }
            })
            .collect()
    }
}

/// Extract clear requested actions for continuity, never skill admissions or
/// completed work. Omit ambiguous alternatives and overlong sequences.
pub(crate) fn workflow_stages(query: &str) -> Vec<String> {
    let workflow = Workflow::parse(query);
    if workflow.oversized()
        || workflow
            .stages
            .iter()
            .any(|s| leading_action(s).is_some() && UNCLEAR.is_match(s))
    {
        return Vec::new();
    }
    workflow
        .stages
        .into_iter()
        .filter(|s| leading_action(s).is_some())
        .map(str::to_owned)
        .collect()
}

fn candidates<'a>(
    skills: &'a [SourceEntry],
    intent: &str,
    exclusions: &[Exclusion],
) -> Vec<SkillSearchMatch<'a>> {
    let normalized = intent.to_ascii_lowercase();
    let terms = tokens(&normalized);
    let direct = skills
        .iter()
        .any(|entry| entry.name.eq_ignore_ascii_case(intent));
    if !direct && UNCLEAR.is_match(intent) {
        return Vec::new();
    }

    let action = leading_action(intent);
    let mut subject = terms.clone();
    subject.retain(|word| !FILLER.contains(&word.as_str()) && Some(word) != action.as_ref());
    let mut matches = rank_skills(skills, &normalized, &terms);
    matches.retain(|candidate| {
        let skill = candidate.skill;
        if direct && !skill.name.eq_ignore_ascii_case(intent) {
            return false;
        }
        let routing = skill.properties.get("routing");
        let actions = routing
            .map(|r| string_array(r, "actions"))
            .unwrap_or_default();
        if exclusions
            .iter()
            .any(|excluded| conflicts(skill, &actions, action.as_deref(), &subject, excluded))
        {
            return false;
        }
        if direct {
            return true;
        }

        let route = catalog_route_score(skill, &terms) > 0;
        let alias = routing.is_some_and(|r| field_score(&terms, r, "aliases", 1) > 0);
        let name = tokens(&skill.name.to_ascii_lowercase());
        let description = tokens(&skill.description.to_ascii_lowercase());
        // A target-only route or alias cannot turn a review into a repair.
        if let Some(verb) = &action {
            if !actions.is_empty()
                && !actions
                    .iter()
                    .any(|value| value_matches(&terms, value) && tokens(value).contains(verb))
            {
                return false;
            }
            if actions.is_empty()
                && !name.contains(verb)
                && !description.contains(verb)
                && !route
                && !alias
            {
                return false;
            }
            // Require independent evidence for a named subject, not just the action.
            return subject.is_empty() || mentions(skill, &subject);
        }
        route
            || alias
            || (subject.len() >= 2
                && (!name.is_disjoint(&subject)
                    || description.intersection(&subject).count() >= 2
                    || routing.is_some_and(|r| mentions_scope(r, &subject))))
    });
    matches
}

fn mentions_scope(fields: &serde_json::Value, subject: &HashSet<String>) -> bool {
    let overlaps = |s: &str| !tokens(&s.to_ascii_lowercase()).is_disjoint(subject);
    fields
        .get("surface")
        .and_then(|s| s.as_str())
        .is_some_and(overlaps)
        || [
            "roles",
            "targets",
            "keywords",
            "aliases",
            "allKeywords",
            "anyKeywords",
        ]
        .into_iter()
        .any(|field| string_array(fields, field).iter().any(|s| overlaps(s)))
}

fn mentions(skill: &SourceEntry, subject: &HashSet<String>) -> bool {
    !tokens(&skill.name.to_ascii_lowercase()).is_disjoint(subject)
        || !tokens(&skill.description.to_ascii_lowercase()).is_disjoint(subject)
        || skill
            .properties
            .get("routing")
            .is_some_and(|r| mentions_scope(r, subject))
        || skill
            .properties
            .get("catalog")
            .and_then(|c| c.get("routes"))
            .and_then(|r| r.as_array())
            .is_some_and(|routes| {
                routes
                    .iter()
                    .any(|r| r.get("match").is_some_and(|m| mentions_scope(m, subject)))
            })
}

struct Exclusion {
    action: Option<String>,
    subject: HashSet<String>,
}

impl Exclusion {
    fn parse(text: &str) -> Vec<Self> {
        static JOIN_ACTIONS: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\s+(?:and|or|nor)\s+").unwrap());
        let body = NEGATION
            .find(text)
            .map_or(text, |marker| text.split_at(marker.end()).1);
        let normalized = body.to_ascii_lowercase();
        let mut exclusions: Vec<_> = JOIN_ACTIONS.split(&normalized).map(Self::clause).collect();
        if exclusions.len() > 1 && exclusions.iter().any(|e| e.action.is_none()) {
            return vec![Self::clause(&normalized)];
        }
        // “Do not edit or repair X” shares X across both verbs.
        if let Some((last, preceding)) = exclusions.split_last_mut() {
            for exclusion in preceding {
                if exclusion.subject.is_empty() {
                    exclusion.subject.clone_from(&last.subject);
                }
            }
        }
        exclusions
    }

    fn clause(normalized: &str) -> Self {
        // In “do not audit the patch”, patch is the subject of the audit.
        let action = leading_action(normalized).or_else(|| {
            normalized
                .split_whitespace()
                .next()
                .filter(|s| change_action(s))
                .map(str::to_owned)
        });
        let mut subject = tokens(normalized);
        subject.retain(|word| !FILLER.contains(&word.as_str()) && Some(word) != action.as_ref());
        Self { action, subject }
    }
}

fn conflicts(
    skill: &SourceEntry,
    actions: &[String],
    requested_action: Option<&str>,
    subject: &HashSet<String>,
    excluded: &Exclusion,
) -> bool {
    use super::admission::{map_authority_label, AuthorityCeiling};

    let target = &excluded.subject;
    // Recognize a global ban after distributing shared subjects. In
    // “do not edit any files or repair X” only the second verb targets X.
    let global_change = excluded.action.as_deref().is_some_and(change_action)
        && target.iter().all(|word| {
            matches!(
                word.as_str(),
                "any" | "all" | "anything" | "file" | "files" | "code" | "source"
            )
        });
    let same_subject = global_change
        || target.is_subset(subject)
        || ((subject.is_empty() || requested_action.is_none()) && mentions(skill, target));
    if !same_subject {
        return false;
    }
    let Some(verb) = &excluded.action else {
        return !target.is_empty();
    };
    if change_action(verb) {
        let modifies = super::frontmatter_authority(skill).is_some_and(|authority| {
            map_authority_label(Some(authority)).0 != AuthorityCeiling::NonMutating
        });
        return modifies
            || actions.iter().any(|verb| change_action(verb))
            || (actions.is_empty() && skill.name.split('-').next().is_some_and(change_action));
    }
    match requested_action {
        Some(action) => action == verb,
        None => actions.contains(verb),
    }
}

const FILLER: &[&str] = &[
    "a", "the", "and", "for", "of", "to", "on", "in", "with", "please", "skill", "skills", "use",
    "only", "again", "just", "then", "it", "repairs", "not", "do", "no", "without", "skip",
    "never", "avoid", "don", "t", "s",
];

fn change_action(word: &str) -> bool {
    matches!(
        word,
        "repair"
            | "repairs"
            | "repairing"
            | "changes"
            | "fix"
            | "fixing"
            | "edit"
            | "editing"
            | "edits"
            | "patch"
            | "patching"
            | "implement"
            | "write"
    )
}

fn competing(best: &SkillSearchMatch<'_>, other: &SkillSearchMatch<'_>) -> bool {
    if best.score == other.score {
        return true;
    }
    fn scope<'a>(entry: &'a SourceEntry, key: &str) -> Option<&'a serde_json::Value> {
        entry.properties.get("routing").and_then(|r| r.get(key))
    }
    best.score - other.score <= best.score / 10
        && (super::frontmatter_authority(best.skill) != super::frontmatter_authority(other.skill)
            || ["surface", "targets"]
                .iter()
                .any(|key| scope(best.skill, key) != scope(other.skill, key)))
}

pub fn search_skills<'a>(
    skills: &'a [SourceEntry],
    query: &str,
    limit: usize,
) -> Vec<SkillSearchMatch<'a>> {
    let normalized_query = query.trim().to_ascii_lowercase();
    if normalized_query.is_empty() || limit == 0 {
        return Vec::new();
    }
    let query_tokens = tokens(&normalized_query);
    let mut matches = rank_skills(skills, &normalized_query, &query_tokens);
    matches.truncate(limit.min(MAX_SEARCH_LIMIT));
    matches
}

fn rank_skills<'a>(
    skills: &'a [SourceEntry],
    normalized_query: &str,
    query_tokens: &HashSet<String>,
) -> Vec<SkillSearchMatch<'a>> {
    let mut matches = skills
        .iter()
        .filter_map(|skill| {
            let score = score_skill(skill, normalized_query, query_tokens);
            (score > 0).then_some(SkillSearchMatch { skill, score })
        })
        .collect::<Vec<_>>();
    matches.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.skill.name.cmp(&right.skill.name))
            .then_with(|| left.skill.path.cmp(&right.skill.path))
    });
    matches
}

fn score_skill(skill: &SourceEntry, normalized_query: &str, query_tokens: &HashSet<String>) -> u32 {
    let name = skill.name.to_ascii_lowercase();
    let routing = skill.properties.get("routing");
    if routing.is_some_and(|routing| {
        string_array(routing, "excludes")
            .iter()
            .any(|value| value_matches(query_tokens, value))
    }) {
        return 0;
    }

    let mut score = 0;
    if name == normalized_query {
        score += 1_000;
    } else if name.contains(normalized_query) {
        score += 400;
    }
    score += overlap_score(query_tokens, &tokens(&name), 80);
    score += overlap_score(
        query_tokens,
        &tokens(&skill.description.to_ascii_lowercase()),
        10,
    );

    if let Some(routing) = routing {
        score += field_score(query_tokens, routing, "actions", 120);
        score += field_score(query_tokens, routing, "roles", 90);
        score += field_score(query_tokens, routing, "targets", 110);
        score += field_score(query_tokens, routing, "keywords", 45);
        score += field_score(query_tokens, routing, "aliases", 80);
        if routing
            .get("surface")
            .and_then(|value| value.as_str())
            .is_some_and(|surface| value_matches(query_tokens, surface))
        {
            score += 100;
        }
    }
    score += catalog_route_score(skill, query_tokens);
    score
}

fn catalog_route_score(skill: &SourceEntry, query_tokens: &HashSet<String>) -> u32 {
    skill
        .properties
        .get("catalog")
        .and_then(|catalog| catalog.get("routes"))
        .and_then(|routes| routes.as_array())
        .into_iter()
        .flatten()
        .filter_map(|route| {
            let route_match = route.get("match")?;
            let has_positive_condition =
                ["actions", "roles", "targets", "allKeywords", "anyKeywords"]
                    .into_iter()
                    .any(|field| !string_array(route_match, field).is_empty())
                    || route_match
                        .get("surface")
                        .and_then(|value| value.as_str())
                        .is_some();
            if !has_positive_condition {
                return None;
            }
            let matches = ["actions", "roles", "targets", "allKeywords"]
                .into_iter()
                .all(|field| {
                    string_array(route_match, field)
                        .iter()
                        .all(|value| value_matches(query_tokens, value))
                })
                && route_match
                    .get("surface")
                    .and_then(|value| value.as_str())
                    .is_none_or(|surface| value_matches(query_tokens, surface))
                && {
                    let any_keywords = string_array(route_match, "anyKeywords");
                    any_keywords.is_empty()
                        || any_keywords
                            .iter()
                            .any(|value| value_matches(query_tokens, value))
                }
                && string_array(route_match, "notKeywords")
                    .iter()
                    .all(|value| !value_matches(query_tokens, value));
            matches.then(|| {
                let priority = route
                    .get("priority")
                    .and_then(|value| value.as_i64())
                    .unwrap_or_default()
                    .max(0) as u32;
                2_000 + priority
            })
        })
        .max()
        .unwrap_or_default()
}

fn field_score(
    query_tokens: &HashSet<String>,
    routing: &serde_json::Value,
    field: &str,
    weight: u32,
) -> u32 {
    string_array(routing, field)
        .iter()
        .filter(|value| value_matches(query_tokens, value))
        .count() as u32
        * weight
}

fn value_matches(query_tokens: &HashSet<String>, value: &str) -> bool {
    let value_tokens = tokens(&value.to_ascii_lowercase());
    !value_tokens.is_empty() && value_tokens.is_subset(query_tokens)
}

fn string_array(value: &serde_json::Value, field: &str) -> Vec<String> {
    value
        .get(field)
        .and_then(|value| value.as_array())
        .into_iter()
        .flatten()
        .filter_map(|value| value.as_str())
        .map(str::to_ascii_lowercase)
        .collect()
}

fn overlap_score(left: &HashSet<String>, right: &HashSet<String>, weight: u32) -> u32 {
    left.intersection(right).count() as u32 * weight
}

fn tokens(value: &str) -> HashSet<String> {
    value
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gosling_sdk_types::custom_requests::{SourceEntry, SourceType};
    use serde_json::json;
    use std::collections::HashMap;

    fn skill(name: &str, routing: serde_json::Value) -> SourceEntry {
        SourceEntry {
            source_type: SourceType::Skill,
            name: name.to_string(),
            description: format!("Synthetic {} workflow", name),
            properties: HashMap::from([("routing".to_string(), routing)]),
            ..Default::default()
        }
    }

    #[test]
    fn continuity_requires_distinct_requests_not_sentence_or_file_boundaries() {
        assert_eq!(
            workflow_stages("Review the MCP server, then audit the logging policy. Preserve APIs or report blockers."),
            ["Review the MCP server", "audit the logging policy"]
        );
        assert_eq!(
            workflow_stages("Do not edit, but review the server, then test it"),
            ["review the server", "test it"]
        );
        assert_eq!(
            workflow_stages("Audit src/service.rs, repair the duplicate, then audit the patch. Preserve public APIs."),
            ["Audit src/service.rs", "repair the duplicate", "audit the patch"]
        );
        assert_eq!(
            workflow_stages("A failure in service.rs. Review Node.js code without repairing it."),
            ["Review Node.js code"]
        );
        for prose in [
            "If needed, then repair the defect, then audit the patch.",
            "Logging broke. The code is in helper.rs. The target is Node.js.",
            "Do not review or repair the patch.",
            "Audit or repair the patch, then test it.",
        ] {
            assert!(workflow_stages(prose).is_empty(), "{prose}");
        }
        assert!(workflow_stages(&["audit"; MAX_SEARCH_LIMIT + 1].join(" then ")).is_empty());
    }

    #[test]
    fn actions_and_subjects_are_independent_even_for_authored_routes() {
        let mut repair = skill(
            "fix",
            json!({"actions": ["repair"], "aliases": ["MCP server"]}),
        );
        repair.properties.insert(
            "catalog".into(),
            json!({
                "routes": [{"skillId":"fix", "match":{"targets":["MCP server"]}}]
            }),
        );
        let skills = [
            repair,
            skill(
                "inspect",
                json!({"actions":["review","audit"], "targets":["MCP server"]}),
            ),
            skill(
                "check",
                json!({"actions":["audit"], "targets":["logging policy"]}),
            ),
        ];
        for query in [
            "Review the MCP server",
            "Audit the MCP server. Do not audit the logging policy.",
            "Audit the MCP server, not the logging policy",
        ] {
            let workflow = Workflow::parse(query);
            let stages = workflow.search(&skills, 5);
            assert_eq!(stages.len(), 1, "{query}");
            assert_eq!(stages[0].status, MatchStatus::Matched, "{query}");
            assert_eq!(stages[0].matches.len(), 1, "{query}");
            assert_eq!(stages[0].matches[0].skill.name, "inspect");
        }
    }

    #[test]
    fn exclusions_are_scoped_and_do_not_reclassify_a_later_request() {
        let skills = [
            skill(
                "inspect",
                json!({"actions": ["review"], "targets": ["Node.js","patch","server"]}),
            ),
            skill(
                "correct",
                json!({"actions": ["repair"], "targets": ["Rust","patch"]}),
            ),
        ];
        let workflow =
            Workflow::parse("Review Node.js without repairing it, then repair the Rust test.");
        let stages = workflow.search(&skills, 1);
        assert_eq!(stages.len(), 2);
        assert_eq!(stages[0].matches[0].skill.name, "inspect");
        assert_eq!(stages[1].matches[0].skill.name, "correct");
        let workflow = Workflow::parse("Repair the Rust test. Do not edit.");
        assert_eq!(
            workflow.search(&skills, 1)[0].status,
            MatchStatus::Abstained
        );
        let workflow = Workflow::parse("Don't repair, but review the patch.");
        assert_eq!(
            workflow.search(&skills, 1)[0].matches[0].skill.name,
            "inspect"
        );
        let workflow = Workflow::parse("If needed, repair the patch.");
        let stages = workflow.search(&skills, 1);
        assert_eq!(stages.len(), 1);
        assert_eq!(stages[0].status, MatchStatus::Abstained);
    }

    #[test]
    fn authored_exclusions_and_aliases_apply_to_each_instance() {
        let skills = [skill(
            "audit-system",
            json!({
                "actions": ["audit"], "targets":["service"], "aliases": ["probe"], "excludes": ["static only"]
            }),
        )];
        let workflow = Workflow::parse("probe, then audit static only; audit the service");
        let stages = workflow.search(&skills, 1);
        assert_eq!(stages.len(), 3);
        assert_eq!(stages[0].status, MatchStatus::Matched);
        assert_eq!(stages[1].status, MatchStatus::Abstained);
        assert_eq!(stages[2].status, MatchStatus::Matched);
    }

    #[test]
    fn structured_routing_outranks_description_only_match() {
        let skills = vec![
            skill(
                "generic-planner",
                json!({
                    "actions": ["plan"],
                    "roles": ["architect"],
                    "surface": "registry",
                    "targets": ["skills"],
                    "keywords": ["index"]
                }),
            ),
            skill("index-notes", json!({})),
        ];

        let matches = search_skills(&skills, "plan architect registry skills index", 5);

        assert_eq!(matches[0].skill.name, "generic-planner");
    }

    #[test]
    fn exclusion_removes_an_otherwise_matching_skill() {
        let skills = vec![skill(
            "audit-runtime",
            json!({
                "actions": ["audit"],
                "roles": ["auditor"],
                "surface": "runtime",
                "targets": ["service"],
                "keywords": ["runtime"],
                "excludes": ["static"]
            }),
        )];

        assert!(search_skills(&skills, "static runtime audit", 5).is_empty());
    }

    #[test]
    fn authored_catalog_route_outranks_generic_keyword_match() {
        let mut routed = skill("special-route", json!({}));
        routed.properties.insert(
            "catalog".to_string(),
            json!({
                "routes": [{
                    "skillId": "special-route",
                    "match": {
                        "actions": ["plan"],
                        "surface": "registry",
                        "targets": ["skills"]
                    },
                    "priority": 10
                }]
            }),
        );
        let skills = vec![skill("plan-registry-skills", json!({})), routed];

        let matches = search_skills(&skills, "plan registry skills", 5);

        assert_eq!(matches[0].skill.name, "special-route");
    }

    #[test]
    fn negative_only_catalog_route_does_not_match() {
        let mut routed = skill("negative-route", json!({}));
        routed.properties.insert(
            "catalog".to_string(),
            json!({
                "routes": [{
                    "skillId": "negative-route",
                    "match": { "notKeywords": ["audit"] },
                    "priority": 100
                }]
            }),
        );

        assert_eq!(catalog_route_score(&routed, &tokens("plan registry")), 0);
    }
}
