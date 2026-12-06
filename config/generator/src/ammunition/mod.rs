#[cfg(test)]
mod fixtures;
mod patch;

use crate::rules::{self, AMMUNITION, FLIGHT, GFX, MISSILES, Rule, is_nil};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use ymb_sdk::{Context, GeneratedFile, Result, ndf};

const FILES: [&str; 4] = [
    AMMUNITION.file,
    MISSILES.file,
    "WeaponDescriptor.ndf",
    FLIGHT.file,
];

pub fn category_name(raw: Option<&str>, definitions: &Map<String, Value>) -> Option<String> {
    let raw = raw?.trim();
    let symbolic = raw.rsplit('/').next()?;
    if symbolic.starts_with("MinMax_") && definitions.contains_key(symbolic) {
        return Some(symbolic[7..].into());
    }
    let number = raw
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())?;
    let mut names = definitions
        .iter()
        .filter(|(name, value)| name.starts_with("MinMax_") && value.as_f64() == Some(number));
    let name = names.next()?.0;
    names.next().is_none().then(|| name[7..].to_owned())
}

pub fn generic_tunings(
    category: Option<&str>,
    name: Option<&str>,
    missile: bool,
    indirect: bool,
) -> Vec<&'static str> {
    if missile {
        return if category == Some("SAM") {
            vec!["range", "aaCycle"]
        } else {
            vec!["range"]
        };
    }
    let mut result = Vec::new();
    if !indirect
        && matches!(
            category,
            Some(
                "AutocanonHE"
                    | "CanonAP"
                    | "DCA"
                    | "MMG_HMG"
                    | "LAW"
                    | "Assault_rifle"
                    | "SMG"
                    | "Gatling"
                    | "Grenade"
                    | "inf_MMG"
                    | "Roquette_AS"
                    | "inf_sniper"
            )
        )
    {
        result.push("range");
    }
    if !indirect
        && matches!(
            category,
            Some(
                "AutocanonHE" | "CanonAP" | "DCA" | "MMG_HMG" | "LAW" | "Assault_rifle" | "inf_MMG"
            )
        )
    {
        result.push("projectileSpeed");
    }
    if category == Some("obusier") {
        result.push("spread");
    }
    if matches!(category, Some("obusier" | "MLRS")) || (category == Some("Mortier") && indirect) {
        result.push("suppression");
    }
    // Aircraft and gunpod gatlings (e.g. GAU-8 / Vulcan / gunpods) must not receive ground AA lock-time penalties.
    let aircraft_gatling = category == Some("Gatling")
        && name.is_some_and(|n| {
            n.contains("GatlingAir")
                || n.contains("_Air")
                || n.contains("_avion")
                || n.starts_with("Ammo_Pod_")
        });
    if matches!(category, Some("DCA" | "Gatling")) && !aircraft_gatling {
        result.push("aaCycle");
    }
    result
}

fn field<'a>(text: &'a str, fields: &[ndf::read::Field<'_>], name: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|field| field.name == name)
        .map(|field| text[field.value.clone()].trim())
}

fn protected(objects: &[ndf::Block<'_>]) -> Vec<std::ops::Range<usize>> {
    objects
        .iter()
        .filter(|block| {
            block.name.is_some_and(|name| {
                let tail = name
                    .strip_prefix("WeaponDescriptor_Y")
                    .or_else(|| name.strip_prefix("Ammo_Y"));
                tail.is_some_and(|tail| {
                    ["S_", "C_", "N_", "Z_"]
                        .iter()
                        .any(|prefix| tail.starts_with(prefix))
                })
            })
        })
        .map(|block| block.span.clone())
        .collect()
}

fn in_protected(block: &ndf::Block<'_>, protected: &[std::ops::Range<usize>]) -> bool {
    protected
        .iter()
        .any(|root| root.start <= block.span.start && root.end >= block.span.end)
}

fn top_level(text: &str) -> Result<HashSet<usize>> {
    Ok(ndf::scan(text)?
        .into_iter()
        .map(|block| block.span.start)
        .collect())
}

struct CachedScan<'a> {
    objects: Vec<ndf::Block<'a>>,
    protected: Vec<std::ops::Range<usize>>,
    inline_flights: HashSet<usize>,
}

struct Extender<'a> {
    rules: &'a [Rule],
    named: Vec<(usize, &'a Rule)>,
    flight_indices: Vec<usize>,
    definitions: Map<String, Value>,
    categories: HashMap<String, Option<String>>,
    flight_names: HashSet<String>,
    variables: &'a Value,
    identity: &'a ndf::operation::Identity,
    notices: Vec<String>,
}

struct Extended {
    files: Vec<(String, String)>,
    notices: Vec<String>,
}

impl<'a> Extender<'a> {
    fn new(
        definitions: Map<String, Value>,
        rules: &'a [Rule],
        variables: &'a Value,
        identity: &'a ndf::operation::Identity,
    ) -> Self {
        let named = rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| {
                rule.source != FLIGHT
                    && rule.source != rules::CUSTOM
                    && rule.matcher.conditions.iter().any(|condition| {
                        condition.on == "name"
                            && !matches!(condition.is.as_str(), "notContains" | "notEquals")
                    })
            })
            .collect();
        let flight_indices = rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| rule.source == FLIGHT)
            .map(|(index, _)| index)
            .collect();
        Self {
            rules,
            named,
            flight_indices,
            definitions,
            categories: HashMap::new(),
            flight_names: HashSet::new(),
            variables,
            identity,
            notices: Vec::new(),
        }
    }

    fn category(&mut self, raw: Option<&str>) -> Option<String> {
        let raw = raw?;
        self.categories
            .entry(raw.to_owned())
            .or_insert_with(|| category_name(Some(raw), &self.definitions))
            .clone()
    }

    fn collect_ammunition<'b>(
        &mut self,
        file: &str,
        path: &str,
        content: &'b str,
    ) -> Result<(Option<String>, CachedScan<'b>)> {
        let objects = ndf::read::objects(content)?;
        let protected_spans = protected(&objects);
        let native_ammunition = [AMMUNITION.file, MISSILES.file].contains(&file);
        let top = if native_ammunition {
            top_level(content)?
        } else {
            HashSet::new()
        };
        let mut selected = Vec::new();
        let mut inline_flights = HashSet::new();
        for block in objects
            .iter()
            .filter(|block| block.type_name == "TAmmunitionDescriptor")
        {
            let text = &content[block.span.clone()];
            let fields = ndf::read::direct_fields(text)?;
            let cat = self.category(field(text, &fields, "MinMaxCategory"));
            let missile_field = fields.iter().find(|f| f.name == "MissileDescriptor");
            let missile = missile_field
                .map(|f| text[f.value.clone()].trim())
                .filter(|value| !is_nil(value));
            if matches!(cat.as_deref(), Some("ATGM" | "AGM" | "SEAD"))
                && let Some(m_field) = missile_field
            {
                inline_flights.insert(block.span.start + m_field.value.start);
            }
            if in_protected(block, &protected_spans) {
                continue;
            }
            if matches!(cat.as_deref(), Some("ATGM" | "AGM" | "SEAD"))
                && let Some(missile_ref) =
                    missile.filter(|value| value.starts_with("$/") || value.starts_with("~/"))
                && let Some(name) = missile_ref.rsplit('/').next()
            {
                self.flight_names.insert(name.to_owned());
            }
            let mut indices = Vec::new();
            let mut custom_matched = false;
            for (index, rule) in self
                .rules
                .iter()
                .enumerate()
                .filter(|(_, rule)| rule.source == rules::CUSTOM)
            {
                if ndf::patch::matches(text, block.name, block.type_name, &rule.matcher)? {
                    indices.push(index);
                    custom_matched = true;
                }
            }
            let is_top_level = top.contains(&block.span.start);
            // Base rules own top-level Ammo_ entries in the native ammunition files.
            let owned_by_base =
                is_top_level && block.name.is_some_and(|name| name.starts_with("Ammo_"));
            if !owned_by_base {
                let domain = if missile.is_some() {
                    MISSILES
                } else {
                    AMMUNITION
                };
                let mut matched_names = HashSet::new();
                for (index, rule) in self.named.iter().filter(|(_, rule)| rule.source == domain) {
                    if ndf::patch::matches(text, block.name, block.type_name, &rule.matcher)? {
                        if !(custom_matched && rule.name == "range") {
                            indices.push(*index);
                        }
                        matched_names.insert(rule.name.as_str());
                    }
                }
                let indirect = field(text, &fields, "TirIndirect")
                    .is_some_and(|raw| ndf::values::parse_scalar(raw).value == true);
                for tuning in
                    generic_tunings(cat.as_deref(), block.name, missile.is_some(), indirect)
                {
                    if matched_names.contains(tuning) || (custom_matched && tuning == "range") {
                        continue;
                    }
                    indices.push(patch::rule_index(self.rules, domain, tuning)?);
                }
            }
            let mut pending = Vec::new();
            for index in indices {
                let rule = &self.rules[index];
                let already_applied = rule.source != rules::CUSTOM
                    && rule.source.file == file
                    && is_top_level
                    && ndf::patch::matches(text, block.name, block.type_name, &rule.matcher)?;
                if !already_applied {
                    pending.push(index);
                }
            }
            if !pending.is_empty() {
                selected.push((block, pending));
            }
        }
        let changed = if selected.is_empty() {
            None
        } else {
            let (updated, notices) = patch::objects(
                content,
                path,
                &selected,
                self.rules,
                self.variables,
                self.identity,
            )?;
            self.notices.extend(notices);
            (updated != *content).then_some(updated)
        };
        Ok((
            changed,
            CachedScan {
                objects,
                protected: protected_spans,
                inline_flights,
            },
        ))
    }

    fn collect_flights(
        &mut self,
        file: &str,
        path: &str,
        text: &str,
        cached: Option<&CachedScan<'_>>,
    ) -> Result<Option<String>> {
        let native_flights = if file == FLIGHT.file {
            top_level(text)?
        } else {
            HashSet::new()
        };
        let fresh_objects;
        let fresh_protected;
        let fresh_inline;
        let (objects, protected_spans, inline_flights) = if let Some(scan) = cached {
            (&scan.objects, &scan.protected, &scan.inline_flights)
        } else {
            fresh_objects = ndf::read::objects(text)?;
            fresh_protected = protected(&fresh_objects);
            let mut inline = HashSet::new();
            for block in fresh_objects
                .iter()
                .filter(|block| block.type_name == "TAmmunitionDescriptor")
            {
                let slice = &text[block.span.clone()];
                let fields = ndf::read::direct_fields(slice)?;
                if matches!(
                    self.category(field(slice, &fields, "MinMaxCategory"))
                        .as_deref(),
                    Some("ATGM" | "AGM" | "SEAD")
                ) && let Some(missile) = fields
                    .iter()
                    .find(|field| field.name == "MissileDescriptor")
                {
                    inline.insert(block.span.start + missile.value.start);
                }
            }
            fresh_inline = inline;
            (&fresh_objects, &fresh_protected, &fresh_inline)
        };
        let mut selected = Vec::new();
        for block in objects.iter().filter(|block| {
            block.type_name == "TEntityDescriptor"
                && !in_protected(block, protected_spans)
                && (block
                    .name
                    .is_some_and(|name| self.flight_names.contains(name))
                    || inline_flights.contains(&block.span.start))
        }) {
            let is_native_top = native_flights.contains(&block.span.start);
            let mut pending = Vec::new();
            for &index in &self.flight_indices {
                let already_applied = is_native_top
                    && ndf::patch::matches(
                        &text[block.span.clone()],
                        block.name,
                        block.type_name,
                        &self.rules[index].matcher,
                    )?;
                if !already_applied {
                    pending.push(index);
                }
            }
            if !pending.is_empty() {
                selected.push((block, pending));
            }
        }
        if selected.is_empty() {
            return Ok(None);
        }
        let (updated, notices) = patch::objects(
            text,
            path,
            &selected,
            self.rules,
            self.variables,
            self.identity,
        )?;
        self.notices.extend(notices);
        Ok(Some(updated))
    }

    fn run(mut self, inputs: &HashMap<String, String>) -> Result<Extended> {
        let mut contents = HashMap::new();
        let mut cached_scans = HashMap::new();
        for file in FILES {
            let path = format!("{GFX}/{file}");
            let (changed, scan) = self.collect_ammunition(file, &path, &inputs[&path])?;
            if let Some(updated) = changed {
                contents.insert(path, updated);
            } else {
                cached_scans.insert(path, scan);
            }
        }
        let mut files = Vec::new();
        for file in FILES {
            let path = format!("{GFX}/{file}");
            let content = contents.remove(&path);
            let text = content.as_deref().unwrap_or(&inputs[&path]);
            let cached = if content.is_none() {
                cached_scans.get(&path)
            } else {
                None
            };
            let flight_result = self.collect_flights(file, &path, text, cached)?;
            let final_text = flight_result.or(content);
            if let Some(result) = final_text.filter(|result| *result != inputs[&path]) {
                files.push((path, result));
            }
        }
        Ok(Extended {
            files,
            notices: self.notices,
        })
    }
}

#[cfg(test)]
pub(super) fn extend(
    inputs: &HashMap<String, String>,
    rules: &[Rule],
    variables: &Value,
    identity: &ndf::operation::Identity,
) -> Result<Vec<(String, String)>> {
    let definitions =
        ndf::read::numeric_definitions(&inputs[&format!("{GFX}/Enums/WeaponsMinMaxCategory.ndf")])?;
    Ok(Extender::new(definitions, rules, variables, identity)
        .run(inputs)?
        .files)
}

pub fn generate(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    let mut rules = Vec::new();
    for source in [AMMUNITION, MISSILES, FLIGHT, rules::CUSTOM] {
        rules.extend(rules::load(ctx, source)?);
    }
    let paths: Vec<_> = FILES
        .into_iter()
        .chain(["Enums/WeaponsMinMaxCategory.ndf"])
        .map(|file| format!("{GFX}/{file}"))
        .collect();
    let inputs = ctx.read_targets(&paths.iter().map(String::as_str).collect::<Vec<_>>())?;
    let identity = ctx.patch_identity("");
    let definitions =
        ndf::read::numeric_definitions(&inputs[&format!("{GFX}/Enums/WeaponsMinMaxCategory.ndf")])?;
    let extended = Extender::new(definitions, &rules, &ctx.variables, &identity).run(&inputs)?;
    for notice in extended.notices {
        ctx.notice(&notice)?;
    }
    extended
        .files
        .into_iter()
        .map(|(file, text)| ctx.output_text(&file, text))
        .collect()
}
