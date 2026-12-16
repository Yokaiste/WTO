use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    ops::Range,
};

use serde::Deserialize;
use serde_json::{Map, Value};
use ymb_sdk::{
    Context, Result, failure,
    ndf::{
        self,
        ops::{BulkEdit, BulkMatch, Operation},
        patch,
    },
};

use crate::{AMMO, CATEGORIES, FLIGHT, MISSILES, WEAPONS, editable_objects_with_top, reference};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Domain {
    Ammunition,
    Missiles,
    Flight,
    Custom,
}

fn native_domain(path: &str) -> Option<Domain> {
    match path {
        AMMO => Some(Domain::Ammunition),
        MISSILES => Some(Domain::Missiles),
        _ => None,
    }
}

struct Rule {
    domain: Domain,
    name: String,
    matcher: BulkMatch,
    edits: Vec<BulkEdit>,
    allow_no_change: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    name: String,
    op: Value,
}

fn load_rules(vars: &Value) -> Result<Vec<Rule>> {
    let mut out = Vec::new();
    for (key, domain) in [
        ("ammunition", Domain::Ammunition),
        ("missiles", Domain::Missiles),
        ("flight", Domain::Flight),
        ("custom", Domain::Custom),
    ] {
        let arr = vars
            .pointer(&format!("/rules/{key}"))
            .and_then(Value::as_array)
            .ok_or_else(|| {
                failure(
                    format!("Missing rules.{key} list."),
                    "Check variables.rules in config/patch/combat.patch.yaml.",
                )
            })?;
        let mut names = HashSet::new();
        for item in arr {
            let raw: RawRule = serde_json::from_value(item.clone()).map_err(|e| {
                failure(
                    format!("Invalid rule in rules.{key}: {e}"),
                    "Check variables.rules in config/patch/combat.patch.yaml.",
                )
            })?;
            if raw.name.trim().is_empty() || !names.insert(raw.name.clone()) {
                return Err(failure(
                    format!(
                        "Empty or duplicate rule name '{}' in rules.{key}.",
                        raw.name
                    ),
                    "Give each rule in this list a unique name.",
                ));
            }
            let Operation::Bulk {
                r#match,
                edits,
                allow_no_change,
                ..
            } = Operation::from_value(raw.op)?
            else {
                return Err(failure(
                    format!("Rule '{}' must be a bulk operation.", raw.name),
                    "Check variables.rules in config/patch/combat.patch.yaml.",
                ));
            };
            out.push(Rule {
                domain,
                name: raw.name,
                matcher: r#match,
                edits,
                allow_no_change: allow_no_change.is_some(),
            });
        }
    }
    Ok(out)
}

fn category_name<'a>(raw: Option<&'a str>, defs: &'a Map<String, Value>) -> Option<&'a str> {
    let raw = raw?.trim();
    let sym = raw.rsplit('/').next()?;
    if let Some(category) = sym.strip_prefix("MinMax_")
        && defs.contains_key(sym)
    {
        return Some(category);
    }
    let num = raw.parse::<f64>().ok().filter(|n| n.is_finite())?;
    let mut matches = defs
        .iter()
        .filter(|(k, v)| k.starts_with("MinMax_") && v.as_f64() == Some(num));
    let first = matches.next()?.0;
    matches.next().is_none().then_some(&first[7..])
}

fn generic_tunings(
    cat: Option<&str>,
    name: Option<&str>,
    missile: bool,
    indirect: bool,
) -> &'static [&'static str] {
    if missile {
        return if cat == Some("SAM") {
            &["range", "aaCycle"]
        } else {
            &["range"]
        };
    }
    let air_gatling = cat == Some("Gatling")
        && name.is_some_and(|n| {
            n.contains("GatlingAir")
                || n.contains("_Air")
                || n.contains("_avion")
                || n.starts_with("Ammo_Pod_")
        });
    match (cat, indirect) {
        (Some("obusier"), _) => &["spread", "suppression"],
        (Some("MLRS"), _) | (Some("Mortier"), true) => &["suppression"],
        (Some("DCA"), false) => &["range", "projectileSpeed", "aaCycle"],
        (Some("Gatling"), false) if !air_gatling => &["range", "aaCycle"],
        (Some("DCA" | "Gatling"), true) if !air_gatling => &["aaCycle"],
        (
            Some("AutocanonHE" | "CanonAP" | "MMG_HMG" | "LAW" | "Assault_rifle" | "inf_MMG"),
            false,
        ) => &["range", "projectileSpeed"],
        (Some("SMG" | "Gatling" | "Grenade" | "Roquette_AS" | "inf_sniper"), false) => &["range"],
        _ => &[],
    }
}

fn field<'a>(src: &'a str, fields: &[ndf::read::Field<'_>], name: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|f| f.name == name)
        .map(|f| src[f.value.clone()].trim())
}

struct Ammo<'a> {
    block: ndf::Block<'a>,
    is_top: bool,
    category: Option<&'a str>,
    missile: bool,
    indirect: bool,
}

struct Flight<'a> {
    block: ndf::Block<'a>,
    is_top: bool,
    inline: bool,
}

#[derive(Default)]
struct Descriptors<'a> {
    ammo: Vec<Ammo<'a>>,
    flights: Vec<Flight<'a>>,
    references: HashSet<&'a str>,
}

fn descriptors<'a>(src: &'a str, defs: &'a Map<String, Value>) -> Result<Descriptors<'a>> {
    let mut scan = Descriptors::default();
    let mut inline_starts = HashSet::new();
    for (block, is_top) in editable_objects_with_top(src)? {
        match block.type_name {
            "TAmmunitionDescriptor" => {
                let text = &src[block.span.clone()];
                let fields = ndf::read::direct_fields(text)?;
                let category = category_name(field(text, &fields, "MinMaxCategory"), defs);
                let indirect = field(text, &fields, "TirIndirect")
                    .is_some_and(|v| ndf::values::parse_scalar(v).value == true);
                let missile_field = fields
                    .iter()
                    .find(|f| f.name == "MissileDescriptor")
                    .filter(|f| !ndf::values::is_nil(&text[f.value.clone()]));
                let missile = missile_field.is_some();
                if matches!(category, Some("ATGM" | "AGM" | "SEAD"))
                    && let Some(f) = missile_field
                {
                    if let Some(name) = reference(&text[f.value.clone()]) {
                        scan.references.insert(name);
                    } else {
                        inline_starts.insert(block.span.start + f.value.start);
                    }
                }
                scan.ammo.push(Ammo {
                    block,
                    is_top,
                    category,
                    missile,
                    indirect,
                });
            }
            "TEntityDescriptor" => {
                let inline = inline_starts.contains(&block.span.start);
                if inline || block.name.is_some() {
                    scan.flights.push(Flight {
                        block,
                        is_top,
                        inline,
                    });
                }
            }
            _ => {}
        }
    }
    Ok(scan)
}

/// Byte ranges of mod-added blocks (`add`, `copy`, or generated blocks) in a pre-WTO base file.
/// Lower-priority YMB mods wrap added `Ammo_*` descriptors in these markers, so WTO can still
/// apply category compatibility rules to them while keeping untouched vanilla `Ammo_*` skipped.
fn mod_added_ranges(src: &str) -> Vec<Range<usize>> {
    if !src.contains("// YMB") {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut active: Option<(&str, usize)> = None;
    let mut offset = 0usize;
    for line in src.split_inclusive('\n') {
        let trimmed = line.trim();
        let end = offset + line.len();
        match active {
            None => {
                if trimmed.starts_with("// YMB-ADD-START ") {
                    active = Some(("// YMB-ADD-END ", offset));
                } else if trimmed.starts_with("// YMB-COPY-START ") {
                    active = Some(("// YMB-COPY-END ", offset));
                } else if trimmed.starts_with("// YMB GENERATED BLOCK START | ") {
                    active = Some(("// YMB GENERATED BLOCK END | ", offset));
                }
            }
            Some((closing, start)) if trimmed.starts_with(closing) => {
                ranges.push(start..end);
                active = None;
            }
            Some(_) => {}
        }
        offset = end;
    }
    ranges
}

/// Top-level `Ammo_*` descriptors already present in vanilla/pre-WTO `base` outside YMB add/copy
/// regions.
fn vanilla_ammo_names<'a>(
    base: &'a HashMap<String, String>,
    path: &str,
) -> Result<HashSet<&'a str>> {
    let Some(src) = base.get(path) else {
        return Ok(HashSet::new());
    };
    let added = mod_added_ranges(src);
    let mut names = HashSet::new();
    let mut ai = 0usize;
    for blk in ndf::scan(src)? {
        if blk.type_name != "TAmmunitionDescriptor" {
            continue;
        }
        let Some(name) = blk.name.filter(|n| n.starts_with("Ammo_")) else {
            continue;
        };
        while ai < added.len() && added[ai].end <= blk.span.start {
            ai += 1;
        }
        let in_mod_block = added
            .get(ai)
            .is_some_and(|r| r.start <= blk.span.start && blk.span.end <= r.end);
        if !in_mod_block {
            names.insert(name);
        }
    }
    Ok(names)
}

fn rule_matches(
    idx: usize,
    rules: &[Rule],
    text: &str,
    blk: &ndf::Block<'_>,
    cache: &mut [Option<bool>],
) -> Result<bool> {
    if let Some(hit) = cache[idx] {
        return Ok(hit);
    }
    let hit = patch::matches(text, blk.name, blk.type_name, &rules[idx].matcher)?;
    cache[idx] = Some(hit);
    Ok(hit)
}

fn apply_selected(
    source: &str,
    selected: Vec<(&ndf::Block<'_>, Vec<usize>)>,
    rules: &[Rule],
    no_change_notices: &mut Vec<String>,
) -> Result<Option<String>> {
    // Deep bulk edits on an ancestor would also rewrite a selected child's fields.
    let mut edits = Vec::new();
    let mut prev_end = 0usize;
    for (blk, mut rule_ids) in selected {
        if blk.span.start < prev_end {
            return Err(failure(
                format!(
                    "Overlapping WTO selections at '{}'.",
                    blk.name.unwrap_or(blk.type_name)
                ),
                "Select either the enclosing descriptor or the nested descriptor.",
            ));
        }
        prev_end = blk.span.end;
        // Name, category, and custom matches must compose in declaration order.
        rule_ids.sort_unstable();
        rule_ids.dedup();
        let mut text = Cow::Borrowed(&source[blk.span.clone()]);
        for idx in rule_ids {
            let (next, changed, already) = patch::apply_bulk_edits(&text, &rules[idx].edits)?;
            if changed == 0 && already == 0 && !rules[idx].allow_no_change {
                let label = blk.name.unwrap_or(blk.type_name);
                no_change_notices.push(format!(
                    "WTO compat rule '{}' matched '{}' with no matching fields.",
                    rules[idx].name, label
                ));
            }
            if changed > 0 {
                text = Cow::Owned(next);
            }
        }
        if let Cow::Owned(owned) = text {
            edits.push(patch::Edit {
                range: blk.span.clone(),
                text: owned,
            });
        }
    }
    (!edits.is_empty())
        .then(|| patch::splice(source, edits))
        .transpose()
}

pub fn extend(
    ctx: &mut Context,
    inputs: &HashMap<String, String>,
    base: &HashMap<String, String>,
) -> Result<Vec<(String, String)>> {
    let rules = load_rules(&ctx.variables)?;
    let defs = ndf::read::numeric_definitions(&inputs[CATEGORIES])?;
    let (outputs, notices) = extend_with(&rules, &defs, inputs, base)?;
    for note in notices {
        ctx.notice(note)?;
    }
    Ok(outputs)
}

type ExtendResult = (Vec<(String, String)>, Vec<String>);

fn extend_with(
    rules: &[Rule],
    defs: &Map<String, Value>,
    inputs: &HashMap<String, String>,
    base: &HashMap<String, String>,
) -> Result<ExtendResult> {
    let by_key: HashMap<(Domain, &str), usize> = rules
        .iter()
        .enumerate()
        .map(|(i, r)| ((r.domain, r.name.as_str()), i))
        .collect();
    let named: Vec<(usize, &Rule)> = rules
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            !matches!(r.domain, Domain::Flight | Domain::Custom)
                && r.matcher.conditions.iter().any(|c| {
                    c.on == "name" && !matches!(c.is.as_str(), "notContains" | "notEquals")
                })
        })
        .collect();
    let custom_ids: Vec<usize> = rules
        .iter()
        .enumerate()
        .filter(|(_, r)| r.domain == Domain::Custom)
        .map(|(i, _)| i)
        .collect();
    let flight_ids: Vec<usize> = rules
        .iter()
        .enumerate()
        .filter(|(_, r)| r.domain == Domain::Flight)
        .map(|(i, _)| i)
        .collect();

    let mut flight_names = HashSet::new();
    let mut pending_files = Vec::new();
    let mut notices: Vec<String> = Vec::new();
    let mut match_cache = vec![None; rules.len()];

    // A reference in a later file can target an earlier one.
    for path in [AMMO, MISSILES, WEAPONS, FLIGHT] {
        let src = &inputs[path];
        let scan = descriptors(src, defs)?;
        flight_names.extend(scan.references);
        let native_dom = native_domain(path);
        let vanilla_ammo = if native_dom.is_some() {
            vanilla_ammo_names(base, path)?
        } else {
            HashSet::new()
        };

        let mut selected = Vec::new();
        for ammo in &scan.ammo {
            let blk = &ammo.block;
            let text = &src[blk.span.clone()];
            match_cache.fill(None);

            let mut rule_ids = Vec::new();
            let mut custom_hit = false;
            for &i in &custom_ids {
                if rule_matches(i, rules, text, blk, &mut match_cache)? {
                    rule_ids.push(i);
                    custom_hit = true;
                }
            }
            let is_top = ammo.is_top && native_dom.is_some();
            let owned_by_base = is_top && blk.name.is_some_and(|n| vanilla_ammo.contains(n));
            if !owned_by_base {
                let dom = if ammo.missile {
                    Domain::Missiles
                } else {
                    Domain::Ammunition
                };
                for &(i, r) in named.iter().filter(|(_, r)| r.domain == dom) {
                    if !(custom_hit && r.name == "range")
                        && rule_matches(i, rules, text, blk, &mut match_cache)?
                    {
                        rule_ids.push(i);
                    }
                }
                for &tuning in generic_tunings(ammo.category, blk.name, ammo.missile, ammo.indirect)
                {
                    if custom_hit && tuning == "range" {
                        continue;
                    }
                    let &idx = by_key.get(&(dom, tuning)).ok_or_else(|| {
                        ymb_sdk::failure(
                            format!("Missing WTO combat rule '{tuning}'."),
                            "Check variables.rules in config/patch/combat.patch.yaml.",
                        )
                    })?;
                    rule_ids.push(idx);
                }
            }

            let mut pending = Vec::new();
            for i in rule_ids {
                let r = &rules[i];
                // Check against the native declarative rule for `path` (even when `r.domain`
                // differs from `native_dom`) so cross-domain blocks are never scaled twice.
                let already = r.domain != Domain::Custom
                    && is_top
                    && match native_dom.and_then(|d| by_key.get(&(d, r.name.as_str())).copied()) {
                        Some(native_idx) => {
                            rule_matches(native_idx, rules, text, blk, &mut match_cache)?
                        }
                        None => false,
                    };
                if !already {
                    pending.push(i);
                }
            }
            if !pending.is_empty() {
                selected.push((blk, pending));
            }
        }
        let updated = apply_selected(src, selected, rules, &mut notices)?;
        pending_files.push((path, updated, scan.flights));
    }

    // Pass 2: Non-vanilla missile flight descriptors (inline or custom-named)
    let mut outputs = Vec::new();
    for (path, updated, flights) in pending_files {
        let text = updated.as_deref().unwrap_or(&inputs[path]);
        // Reparse only if Pass 1 shifted spans in a file that contains flight descriptors.
        let flights = if updated.is_some() && !flights.is_empty() {
            descriptors(text, defs)?.flights
        } else {
            flights
        };
        let mut selected = Vec::new();
        for flight in &flights {
            let blk = &flight.block;
            if !flight.inline && !blk.name.is_some_and(|n| flight_names.contains(n)) {
                continue;
            }
            let is_top = flight.is_top && path == FLIGHT;
            let mut pending = Vec::new();
            for &i in &flight_ids {
                let already = is_top
                    && patch::matches(
                        &text[blk.span.clone()],
                        blk.name,
                        blk.type_name,
                        &rules[i].matcher,
                    )?;
                if !already {
                    pending.push(i);
                }
            }
            if !pending.is_empty() {
                selected.push((blk, pending));
            }
        }
        let final_text = apply_selected(text, selected, rules, &mut notices)?.or(updated);
        if let Some(t) = final_text.filter(|t| *t != inputs[path]) {
            ndf::validate(&t)?;
            outputs.push((path.into(), t));
        }
    }
    Ok((outputs, notices))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_rule(name: &str) -> Value {
        json!({
            "name": name,
            "op": {
                "op": "bulk",
                "match": {"conditions": [{"on":"name", "is":"startsWith", "value":"Native_"}]},
                "edits": [{"field":"Value", "multiply":2}]
            }
        })
    }

    fn custom_inputs(src: &str) -> HashMap<String, String> {
        HashMap::from([
            (AMMO.into(), String::new()),
            (MISSILES.into(), String::new()),
            (WEAPONS.into(), src.into()),
            (FLIGHT.into(), String::new()),
        ])
    }

    #[test]
    fn ambiguous_numeric_aliases_require_a_symbolic_category() {
        let defs = ndf::read::numeric_definitions("MinMax_SMG is 7\nMinMax_SAM is 7").unwrap();
        assert_eq!(category_name(Some("7.0"), &defs), None);
        assert_eq!(category_name(Some("~/MinMax_SMG"), &defs), Some("SMG"));
    }

    #[test]
    fn matching_name_and_category_only_applies_the_rule_once() {
        let rules = load_rules(&json!({"rules":{
            "ammunition":[test_rule("range")], "missiles":[], "flight":[], "custom":[]
        }}))
        .unwrap();
        let defs = ndf::read::numeric_definitions("MinMax_SMG is 7").unwrap();
        let source = "Native_Item is TAmmunitionDescriptor(MinMaxCategory = 7 Value = 2)";
        let (out, _) = extend_with(&rules, &defs, &custom_inputs(source), &HashMap::new()).unwrap();
        assert_eq!(
            out,
            [(WEAPONS.to_owned(), source.replace("Value = 2", "Value = 4"))]
        );
    }

    #[test]
    fn category_fallback_respects_declaration_order_and_specific_overrides() {
        let defs = ndf::read::numeric_definitions("MinMax_SMG is 7").unwrap();
        let mut fixed = test_rule("fixed");
        fixed["op"]["match"]["conditions"][0]["value"] = json!("Custom_");
        fixed["op"]["edits"] = json!([{"field":"Value","set":5}]);
        let rules = load_rules(&json!({"rules":{
            "ammunition":[test_rule("range"), fixed], "missiles":[], "flight":[], "custom":[]
        }}))
        .unwrap();
        let source = "Custom_Item is TAmmunitionDescriptor(MinMaxCategory = 7 Value = 2)";
        let (out, notes) =
            extend_with(&rules, &defs, &custom_inputs(source), &HashMap::new()).unwrap();
        assert!(notes.is_empty());
        assert_eq!(
            out,
            [(WEAPONS.to_owned(), source.replace("Value = 2", "Value = 5"))]
        );
    }

    #[test]
    fn nested_selection_rejects_overlapping_deep_edits() {
        let rules = load_rules(&json!({"rules":{
            "ammunition":[test_rule("range")], "missiles":[], "flight":[], "custom":[]
        }}))
        .unwrap();
        let inputs = custom_inputs(
            "Native_Outer is TAmmunitionDescriptor(Value = 2 Nested = Native_Inner is TAmmunitionDescriptor(Value = 4))",
        );
        let err = extend_with(&rules, &Map::new(), &inputs, &HashMap::new()).unwrap_err();
        assert!(err.reason.contains("Native_Inner"));
    }

    #[test]
    fn expected_no_change_is_silent_without_hiding_other_missing_fields() {
        let mut optional = test_rule("optional");
        optional["op"]["allowNoChange"] = json!("Optional field in older content.");
        let rules = load_rules(&json!({"rules":{
            "ammunition":[optional,test_rule("required")], "missiles":[], "flight":[], "custom":[]
        }}))
        .unwrap();
        let inputs = custom_inputs("Native_Item is TAmmunitionDescriptor()");
        let (out, notes) = extend_with(&rules, &Map::new(), &inputs, &HashMap::new()).unwrap();
        assert!(out.is_empty());
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("required"));
    }

    #[test]
    fn rule_names_must_be_unique_within_each_domain() {
        let mut vars = json!({"rules":{
            "ammunition":[test_rule("range")], "missiles":[test_rule("range")],
            "flight":[], "custom":[]
        }});
        assert!(load_rules(&vars).is_ok());
        vars["rules"]["custom"] = json!([test_rule(" "), test_rule("other")]);
        assert!(load_rules(&vars).is_err());
        vars["rules"]["custom"] = json!([test_rule("extra"), test_rule("extra")]);
        assert!(load_rules(&vars).is_err());
    }

    #[test]
    fn late_and_bare_references_resolve_without_leaking_protected_subtrees() {
        let rules = load_rules(&json!({"rules":{
            "ammunition":[], "missiles":[], "flight":[test_rule("flight")], "custom":[]
        }}))
        .unwrap();
        let defs = ndf::read::numeric_definitions("MinMax_ATGM is 9").unwrap();
        let inputs = HashMap::from([
            (
                AMMO.into(),
                "Shared is TEntityDescriptor(Value = 2)\nBareRef is TEntityDescriptor(Value = 5)\nPrivate is TEntityDescriptor(Value = 3)".into(),
            ),
            (
                MISSILES.into(),
                "Ammo_Test is TAmmunitionDescriptor(MinMaxCategory = ~/MinMax_ATGM MissileDescriptor = ~/Shared)\nAmmo_Bare is TAmmunitionDescriptor(MinMaxCategory = ~/MinMax_ATGM MissileDescriptor = BareRef)".into(),
            ),
            (
                WEAPONS.into(),
                "WeaponDescriptor_YZ_Test is TWeaponManagerModuleDescriptor(Child = TAmmunitionDescriptor(MinMaxCategory = 9 MissileDescriptor = ~/Private))".into(),
            ),
            (FLIGHT.into(), String::new()),
        ]);
        let base = HashMap::from([(MISSILES.into(), inputs[MISSILES].clone())]);
        let (out, notes) = extend_with(&rules, &defs, &inputs, &base).unwrap();
        assert!(notes.is_empty());
        assert_eq!(
            out,
            [(
                AMMO.to_owned(),
                inputs[AMMO]
                    .replace("Value = 2", "Value = 4")
                    .replace("Value = 5", "Value = 10")
            )]
        );
    }

    #[test]
    fn generic_tunings_protect_air_gatlings_and_handle_categories() {
        assert_eq!(
            generic_tunings(Some("CanonAP"), Some("Custom_Gun"), false, false),
            vec!["range", "projectileSpeed"]
        );
        assert_eq!(
            generic_tunings(Some("SAM"), Some("Custom_SAM"), true, false),
            vec!["range", "aaCycle"]
        );
        assert_eq!(
            generic_tunings(Some("Gatling"), Some("Ammo_GatlingAir_GAU8"), false, false),
            vec!["range"]
        );
        assert_eq!(
            generic_tunings(Some("Gatling"), Some("Ammo_Gatling_Shilka"), false, false),
            vec!["range", "aaCycle"]
        );
    }

    #[test]
    fn base_detection_skips_vanilla_ammo_but_tunes_mod_added_and_skips_ysm() {
        let defs = ndf::read::numeric_definitions("MinMax_CanonAP is 7\n").unwrap();
        let vars = json!({
            "rules": {
                "ammunition": [
                    {
                        "name": "range",
                        "op": {
                            "op": "bulk",
                            "match": { "conditions": [{ "on": "name", "is": "startsWith", "value": "Ammo_Canon" }] },
                            "edits": [{ "field": "MaximumRangeGRU", "multiply": 2 }]
                        }
                    },
                    {
                        "name": "projectileSpeed",
                        "op": {
                            "op": "bulk",
                            "match": { "conditions": [{ "on": "name", "is": "startsWith", "value": "Ammo_Canon" }] },
                            "edits": [{ "field": "ProjectileSpeedGRU", "multiply": 1.5 }]
                        }
                    }
                ],
                "missiles": [],
                "flight": [],
                "custom": []
            }
        });
        let rules = load_rules(&vars).unwrap();
        let ammo_src = "\
Ammo_Pod_Vanilla is TAmmunitionDescriptor(MinMaxCategory = 7 MaximumRangeGRU = 1000 ProjectileSpeedGRU = 100)
// YMB-ADD-START {\"id\":\"abc\",\"patchId\":\"other.mod\"}
Ammo_ModAdded is TAmmunitionDescriptor(MinMaxCategory = 7 MaximumRangeGRU = 1000 ProjectileSpeedGRU = 100)
// YMB-ADD-END {\"id\":\"abc\",\"patchId\":\"other.mod\"}
Ammo_YS_Super is TAmmunitionDescriptor(MinMaxCategory = 7 MaximumRangeGRU = 1000 ProjectileSpeedGRU = 100)
";
        let inputs = HashMap::from([
            (AMMO.into(), ammo_src.into()),
            (MISSILES.into(), String::new()),
            (WEAPONS.into(), String::new()),
            (FLIGHT.into(), String::new()),
        ]);
        let (res, _) = extend_with(&rules, &defs, &inputs, &inputs).unwrap();
        let out: HashMap<_, _> = res.into_iter().collect();
        assert!(out[AMMO].contains("Ammo_Pod_Vanilla is TAmmunitionDescriptor(MinMaxCategory = 7 MaximumRangeGRU = 1000 ProjectileSpeedGRU = 100)"));
        assert!(out[AMMO].contains("Ammo_ModAdded is TAmmunitionDescriptor(MinMaxCategory = 7 MaximumRangeGRU = 2000 ProjectileSpeedGRU = 150)"));
        assert!(out[AMMO].contains("Ammo_YS_Super is TAmmunitionDescriptor(MinMaxCategory = 7 MaximumRangeGRU = 1000 ProjectileSpeedGRU = 100)"));
    }

    #[test]
    fn cross_domain_blocks_are_not_double_scaled_and_custom_rules_override_range() {
        let defs =
            ndf::read::numeric_definitions("MinMax_CanonAP is 7\nMinMax_ATGM is 9\n").unwrap();
        let vars = json!({
            "rules": {
                "ammunition": [
                    {
                        "name": "range",
                        "op": {
                            "op": "bulk",
                            "match": {
                                "mode": "any",
                                "conditions": [{ "on": "name", "is": "endsWith", "value": "Direct" }]
                            },
                            "edits": [{ "field": "MaximumRangeGRU", "multiply": 2 }]
                        }
                    },
                    {
                        "name": "projectileSpeed",
                        "op": {
                            "op": "bulk",
                            "match": { "conditions": [{ "on": "name", "is": "startsWith", "value": "Ammo_Canon" }] },
                            "edits": [{ "field": "ProjectileSpeedGRU", "multiply": 1.5 }]
                        }
                    }
                ],
                "missiles": [
                    {
                        "name": "range",
                        "op": {
                            "op": "bulk",
                            "match": { "conditions": [{ "on": "type", "is": "startsWith", "value": "TAmmunitionDescriptor" }] },
                            "edits": [{ "field": "MaximumRangeGRU", "multiply": 2 }]
                        }
                    }
                ],
                "flight": [],
                "custom": [
                    {
                        "name": "fixedRange",
                        "op": {
                            "op": "bulk",
                            "match": { "conditions": [{ "on": "name", "is": "startsWith", "value": "Special_" }] },
                            "edits": [{ "field": "MaximumRangeGRU", "set": 12000 }]
                        }
                    }
                ]
            }
        });
        let rules = load_rules(&vars).unwrap();
        let inputs = HashMap::from([
            (
                AMMO.into(),
                // Already doubled by native `endsWith: Direct` on AMMO; MissileDescriptor must not re-double range.
                "Custom_ATGM_Direct is TAmmunitionDescriptor(MinMaxCategory = 9 MaximumRangeGRU = 2000 MissileDescriptor = ~/M)\n\
                 Special_Cannon is TAmmunitionDescriptor(MinMaxCategory = 7 MaximumRangeGRU = 1000 ProjectileSpeedGRU = 100)\n"
                    .into(),
            ),
            (
                MISSILES.into(),
                // Already doubled by native `type: TAmmunitionDescriptor` on MISSILES; non-missile must only get projectileSpeed.
                "Custom_GunInMissiles is TAmmunitionDescriptor(MinMaxCategory = 7 MaximumRangeGRU = 2000 ProjectileSpeedGRU = 100)\n"
                    .into(),
            ),
            (WEAPONS.into(), String::new()),
            (FLIGHT.into(), String::new()),
        ]);
        let (res, _) = extend_with(&rules, &defs, &inputs, &HashMap::new()).unwrap();
        let (res2, _) = extend_with(&rules, &defs, &inputs, &HashMap::new()).unwrap();
        assert_eq!(res, res2);
        let out: HashMap<_, _> = res.into_iter().collect();
        assert!(out[AMMO].contains("Custom_ATGM_Direct is TAmmunitionDescriptor(MinMaxCategory = 9 MaximumRangeGRU = 2000 MissileDescriptor = ~/M)"));
        assert!(out[AMMO].contains("Special_Cannon is TAmmunitionDescriptor(MinMaxCategory = 7 MaximumRangeGRU = 12000 ProjectileSpeedGRU = 150)"));
        assert!(out[MISSILES].contains("Custom_GunInMissiles is TAmmunitionDescriptor(MinMaxCategory = 7 MaximumRangeGRU = 2000 ProjectileSpeedGRU = 150)"));
    }

    #[test]
    fn compat_respects_tir_indirect_and_scales_inline_atgm_missile_flight() {
        let defs =
            ndf::read::numeric_definitions("MinMax_Mortier is 4\nMinMax_ATGM is 9\n").unwrap();
        let vars = json!({
            "rules": {
                "ammunition": [
                    {
                        "name": "suppression",
                        "op": {
                            "op": "bulk",
                            "match": { "conditions": [{ "on": "name", "is": "startsWith", "value": "Ammo_Mort" }] },
                            "edits": [{ "field": "SuppressDamages", "multiply": 2 }]
                        }
                    }
                ],
                "missiles": [
                    {
                        "name": "range",
                        "op": {
                            "op": "bulk",
                            "match": { "conditions": [{ "on": "name", "is": "startsWith", "value": "Ammo_ATGM" }] },
                            "edits": [{ "field": "MaximumRangeGRU", "multiply": 1.5 }]
                        }
                    }
                ],
                "flight": [
                    {
                        "name": "speed",
                        "op": {
                            "op": "bulk",
                            "match": { "conditions": [{ "on": "name", "is": "startsWith", "value": "Missile_ATGM" }] },
                            "edits": [{ "field": "MaxSpeedInKmph", "multiply": 2 }]
                        }
                    }
                ],
                "custom": []
            }
        });
        let rules = load_rules(&vars).unwrap();
        let inputs = HashMap::from([
            (
                AMMO.into(),
                "Custom_Mortar is TAmmunitionDescriptor(MinMaxCategory = 4 TirIndirect = True SuppressDamages = 50)\nCustom_DirectMortar is TAmmunitionDescriptor(MinMaxCategory = 4 TirIndirect = False SuppressDamages = 50)\n".into(),
            ),
            (
                MISSILES.into(),
                "Custom_ATGM is TAmmunitionDescriptor(MinMaxCategory = 9 MaximumRangeGRU = 900 MissileDescriptor = TEntityDescriptor(MaxSpeedInKmph = 300))\n".into(),
            ),
            (WEAPONS.into(), String::new()),
            (FLIGHT.into(), String::new()),
        ]);
        let (res, _) = extend_with(&rules, &defs, &inputs, &HashMap::new()).unwrap();
        let out: HashMap<_, _> = res.into_iter().collect();
        assert!(out[AMMO].contains("Custom_Mortar is TAmmunitionDescriptor(MinMaxCategory = 4 TirIndirect = True SuppressDamages = 100)"));
        assert!(out[AMMO].contains("Custom_DirectMortar is TAmmunitionDescriptor(MinMaxCategory = 4 TirIndirect = False SuppressDamages = 50)"));
        assert!(out[MISSILES].contains("MaximumRangeGRU = 1350"));
        assert!(out[MISSILES].contains("MaxSpeedInKmph = 600"));
    }

    #[test]
    fn combat_patch_defines_every_generic_tuning_rule() {
        let yaml = include_str!("../../patch/combat.patch.yaml");
        let mut by_section: HashMap<&str, HashSet<&str>> = HashMap::new();
        let mut in_rules = false;
        let mut section: Option<&str> = None;
        for line in yaml.lines() {
            if !in_rules {
                if line == "  rules:" {
                    in_rules = true;
                }
                continue;
            }
            if !line.is_empty() && !line.trim_start().starts_with('#') && !line.starts_with("   ") {
                break;
            }
            if let Some(key) = line
                .strip_prefix("    ")
                .and_then(|s| s.strip_suffix(':'))
                .filter(|s| !s.starts_with(' '))
            {
                section = Some(key);
            } else if let (Some(sec), Some(name)) =
                (section, line.strip_prefix("      - name: ").map(str::trim))
            {
                by_section.entry(sec).or_default().insert(name);
            }
        }
        for rule in [
            "range",
            "projectileSpeed",
            "spread",
            "suppression",
            "aaCycle",
        ] {
            assert!(
                by_section
                    .get("ammunition")
                    .is_some_and(|s| s.contains(rule)),
                "missing rules.ammunition.{rule} in combat.patch.yaml"
            );
        }
        for rule in ["range", "aaCycle"] {
            assert!(
                by_section.get("missiles").is_some_and(|s| s.contains(rule)),
                "missing rules.missiles.{rule} in combat.patch.yaml"
            );
        }
        assert!(
            by_section
                .get("flight")
                .is_some_and(|s| s.contains("flight")),
            "missing rules.flight.flight in combat.patch.yaml"
        );
    }
}
