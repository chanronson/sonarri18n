//! Expected-language derivation (§7 total order, §7.1 Radarr profile,
//! §7.2 Sonarr custom formats) and check-mode resolution. Verdict
//! evaluation itself stays in `evidence::evaluate_verdict`, called with
//! `config.language.chinese_family` at every verdict call site.

use crate::arr::{CustomFormat, LanguageRef, QualityProfile};
use crate::config::{
    Config, DerivationStrategy, InstanceConfig, InstanceKind, InstanceOverrides, OverridesConfig,
};
use crate::evidence::{CheckMode, ExpectedLanguages};
use crate::lang::{normalise_language, ChineseFamily, LangCode, LanguageMap};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq)]
pub struct DerivationInput {
    pub kind: InstanceKind,
    pub media_id: i64,
    pub tvdb_id: Option<i64>,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub original_language: Option<LanguageRef>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DerivationResult {
    pub expected: Option<ExpectedLanguages>,
    pub check_mode: CheckMode,
}

fn item_id(input: &DerivationInput) -> Option<String> {
    match input.kind {
        InstanceKind::Sonarr => input.tvdb_id,
        InstanceKind::Radarr => input.tmdb_id,
    }
    .map(|id| id.to_string())
}

fn normalise_list(
    values: &[LangCode],
    family: ChineseFamily,
    map: &LanguageMap,
) -> BTreeSet<LangCode> {
    values
        .iter()
        .filter_map(|value| normalise_language(value, family, Some(map)))
        .collect()
}

fn expected_from(
    values: Option<&Vec<LangCode>>,
    family: ChineseFamily,
    map: &LanguageMap,
) -> Option<ExpectedLanguages> {
    let codes = normalise_list(values?, family, map);
    (!codes.is_empty()).then_some(ExpectedLanguages { codes })
}

/// Resolves a tolerant language reference (§7, §7.1, §7.2, §8.6):
/// an id (bare numeric, or `id` present on an object) resolves through
/// the `GET /language` id-to-name map and never falls back to a literal
/// name on a map miss; a bare name normalises via §8.6. `Any`/`Original`
/// resolve to no language. Nothing is guessed.
fn resolve_language_ref(
    reference: &LanguageRef,
    family: ChineseFamily,
    map: &LanguageMap,
) -> Option<LangCode> {
    match reference {
        LanguageRef::Id(id) => map
            .name_for_id(*id)
            .and_then(|name| normalise_language(name, family, Some(map))),
        LanguageRef::Name(name) => normalise_language(name, family, Some(map)),
        LanguageRef::Object { id, name } => match id {
            Some(id) => map
                .name_for_id(*id)
                .and_then(|name| normalise_language(name, family, Some(map))),
            None => name
                .as_deref()
                .and_then(|name| normalise_language(name, family, Some(map))),
        },
    }
}

fn profile_languages(
    kind: InstanceKind,
    profile: Option<&QualityProfile>,
    custom_formats: &[CustomFormat],
    family: ChineseFamily,
    map: &LanguageMap,
) -> BTreeSet<LangCode> {
    let Some(profile) = profile else {
        return BTreeSet::new();
    };
    match kind {
        InstanceKind::Radarr => profile
            .language
            .as_ref()
            .and_then(|language| resolve_language_ref(language, family, map))
            .into_iter()
            .collect(),
        InstanceKind::Sonarr => {
            // Only formats listed in formatItems participate; score is
            // ignored for required=true language specs (§7.2).
            let listed: BTreeSet<i64> = profile
                .format_items
                .iter()
                .map(|item| item.format_id)
                .collect();
            let mut codes = BTreeSet::new();
            for format in custom_formats {
                if !listed.contains(&format.id) {
                    continue;
                }
                for spec in &format.specs {
                    if !spec
                        .implementation
                        .trim()
                        .eq_ignore_ascii_case("LanguageSpecification")
                    {
                        continue;
                    }
                    if !spec.required || spec.negate || spec.except_language {
                        continue;
                    }
                    // spec.value is consulted only when spec.language is absent.
                    let Some(source) = spec.language.as_ref().or(spec.value.as_ref()) else {
                        continue;
                    };
                    if let Some(code) = resolve_language_ref(source, family, map) {
                        codes.insert(code);
                    }
                }
            }
            codes
        }
    }
}

fn title_key(title: &str) -> String {
    title.trim().to_lowercase()
}

fn lookup_title<'a>(
    map: &'a BTreeMap<String, Vec<LangCode>>,
    title: &str,
) -> Option<&'a Vec<LangCode>> {
    let wanted = title_key(title);
    if wanted.is_empty() {
        return None;
    }
    map.iter()
        .find(|(key, _)| title_key(key) == wanted)
        .map(|(_, values)| values)
}

fn lookup_check_mode_title(map: &BTreeMap<String, CheckMode>, title: &str) -> Option<CheckMode> {
    let wanted = title_key(title);
    if wanted.is_empty() {
        return None;
    }
    map.iter()
        .find(|(key, _)| title_key(key) == wanted)
        .map(|(_, mode)| *mode)
}

fn global_id_map(
    overrides: &OverridesConfig,
    kind: InstanceKind,
) -> &BTreeMap<String, Vec<LangCode>> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_ids,
        InstanceKind::Radarr => &overrides.radarr_ids,
    }
}

fn global_title_map(
    overrides: &OverridesConfig,
    kind: InstanceKind,
) -> &BTreeMap<String, Vec<LangCode>> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_titles,
        InstanceKind::Radarr => &overrides.radarr_titles,
    }
}

fn instance_id_map(
    overrides: &InstanceOverrides,
    kind: InstanceKind,
) -> &BTreeMap<String, Vec<LangCode>> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_ids,
        InstanceKind::Radarr => &overrides.radarr_ids,
    }
}

fn instance_title_map(
    overrides: &InstanceOverrides,
    kind: InstanceKind,
) -> &BTreeMap<String, Vec<LangCode>> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_titles,
        InstanceKind::Radarr => &overrides.radarr_titles,
    }
}

fn resolve_check_mode(
    input: &DerivationInput,
    config: &Config,
    instance: &InstanceConfig,
) -> CheckMode {
    let id = item_id(input);
    let instance_overrides = config.overrides.instance.get(&instance.name);
    if let (Some(id), Some(overrides)) = (&id, instance_overrides) {
        if let Some(mode) = overrides.check_mode_ids.get(id) {
            return *mode;
        }
    }
    if let Some(id) = &id {
        if let Some(mode) = config.overrides.check_mode_ids.get(id) {
            return *mode;
        }
    }
    if let Some(overrides) = instance_overrides {
        if let Some(mode) = lookup_check_mode_title(&overrides.check_mode_titles, &input.title) {
            return mode;
        }
    }
    if let Some(mode) = lookup_check_mode_title(&config.overrides.check_mode_titles, &input.title) {
        return mode;
    }
    if let Some(mode) = instance.check_mode {
        return mode;
    }
    config.engine.check_mode
}

/// Computes `E` and `check_mode` for one item (§7 total order).
/// Stops at the first rank returning a non-empty, normalisable value;
/// rank 9 (`expected: None`, `no_expected_language`) is reached only
/// when ranks 1-8 yield nothing, never by guessing.
pub fn derive_languages(
    input: &DerivationInput,
    profile: Option<&QualityProfile>,
    custom_formats: &[CustomFormat],
    language_map: &LanguageMap,
    config: &Config,
    instance: &InstanceConfig,
) -> DerivationResult {
    // `profile_or_config` is the only v1 derivation strategy (§7, A1);
    // the enum has no other variant, so unknown values cannot reach here.
    let DerivationStrategy::ProfileOrConfig = config.language.derivation_strategy;
    let family = config.language.chinese_family;
    let check_mode = resolve_check_mode(input, config, instance);
    let instance_overrides = config.overrides.instance.get(&instance.name);
    let id = item_id(input);

    // Rank 1: instance ID. Rank 2: global ID.
    for candidate in [
        instance_overrides.and_then(|overrides| {
            id.as_ref()
                .and_then(|id| instance_id_map(overrides, input.kind).get(id))
        }),
        id.as_ref()
            .and_then(|id| global_id_map(&config.overrides, input.kind).get(id)),
    ] {
        if let Some(expected) = expected_from(candidate, family, language_map) {
            return DerivationResult {
                expected: Some(expected),
                check_mode,
            };
        }
    }
    // Rank 3: instance title. Rank 4: global title.
    for candidate in [
        instance_overrides.and_then(|overrides| {
            lookup_title(instance_title_map(overrides, input.kind), &input.title)
        }),
        lookup_title(
            global_title_map(&config.overrides, input.kind),
            &input.title,
        ),
    ] {
        if let Some(expected) = expected_from(candidate, family, language_map) {
            return DerivationResult {
                expected: Some(expected),
                check_mode,
            };
        }
    }
    // Rank 5: profile (§7.1 Radarr / §7.2 Sonarr).
    let profile_codes =
        profile_languages(input.kind, profile, custom_formats, family, language_map);
    if !profile_codes.is_empty() {
        return DerivationResult {
            expected: Some(ExpectedLanguages {
                codes: profile_codes,
            }),
            check_mode,
        };
    }
    // Rank 6: original language, only when the fallback is enabled.
    if config.language.use_original_language_fallback {
        if let Some(code) = input
            .original_language
            .as_ref()
            .and_then(|reference| resolve_language_ref(reference, family, language_map))
        {
            return DerivationResult {
                expected: Some(ExpectedLanguages {
                    codes: BTreeSet::from([code]),
                }),
                check_mode,
            };
        }
    }
    // Rank 7: instance default (explicit [] skips this rank only).
    if let Some(expected) = expected_from(instance.default_languages.as_ref(), family, language_map)
    {
        return DerivationResult {
            expected: Some(expected),
            check_mode,
        };
    }
    // Rank 8: global default (explicit [] skips this rank only).
    if let Some(expected) = expected_from(
        Some(&config.language.default_languages),
        family,
        language_map,
    ) {
        return DerivationResult {
            expected: Some(expected),
            check_mode,
        };
    }
    // Rank 9: no expected language; never guess.
    DerivationResult {
        expected: None,
        check_mode,
    }
}
