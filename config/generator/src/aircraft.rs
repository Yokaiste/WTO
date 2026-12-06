use crate::rules::is_nil;
use std::collections::{BTreeMap, HashMap};
use ymb_sdk::{Context, GeneratedFile, Result, ndf};

const UNITS: &str = "GameData/Generated/Gameplay/TacticalUnits.ndf";
const WEAPONS: &str = "GameData/Generated/Gameplay/Gfx/WeaponDescriptor.ndf";
const AMMO: [&str; 2] = [
    "GameData/Generated/Gameplay/Gfx/Ammunition.ndf",
    "GameData/Generated/Gameplay/Gfx/AmmunitionMissiles.ndf",
];

fn field<'a>(source: &'a str, name: &str) -> Result<Option<&'a str>> {
    Ok(ndf::read::direct_fields(source)?
        .into_iter()
        .find(|f| f.name == name)
        .map(|f| source[f.value].trim()))
}

fn number(source: &str, name: &str) -> Result<Option<f64>> {
    Ok(field(source, name)?
        .and_then(|raw| ndf::values::parse_scalar(raw).value.as_f64())
        .filter(|v| v.is_finite()))
}

fn reference(raw: &str) -> Option<&str> {
    let name = raw
        .strip_prefix("$/GFX/Weapon/")
        .or_else(|| raw.strip_prefix("~/"))
        .unwrap_or(raw);
    (!name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
        .then_some(name)
}

fn is_inline_ammunition(raw: &str) -> bool {
    ndf::scan(raw)
        .ok()
        .and_then(|blocks| blocks.into_iter().next())
        .is_some_and(|block| block.type_name == "TAmmunitionDescriptor" && block.body.is_some())
}

fn clone_descriptor(source: &str, name: &str, namespace: &str) -> Result<String> {
    let block = ndf::scan(source)?.into_iter().next().ok_or_else(|| {
        ymb_sdk::failure("Missing descriptor body.", "Check the aircraft weapon.")
    })?;
    let body = block.body.ok_or_else(|| {
        ymb_sdk::failure("Missing descriptor body.", "Check the aircraft weapon.")
    })?;
    let mut rendered = format!("export {name} is {}{}\n", block.type_name, &source[body]);
    let mut edits = Vec::new();
    let mut used: HashMap<String, usize> = HashMap::new();
    for nested in ndf::read::objects(&rendered)? {
        if nested.span.start == 0 {
            continue;
        }
        let (Some(inner_name), Some(inner_body)) = (nested.name, nested.body) else {
            continue;
        };
        let header = &rendered[nested.span.start..inner_body.start];
        let Some(pos) = header.find(inner_name) else {
            continue;
        };
        let count = used.entry(inner_name.to_owned()).or_insert(0);
        *count += 1;
        let replacement = if *count == 1 {
            format!("{name}_{inner_name}")
        } else {
            format!("{name}_{inner_name}_{count}")
        };
        edits.push(ndf::patch::Edit {
            range: nested.span.start + pos..nested.span.start + pos + inner_name.len(),
            text: replacement,
        });
    }
    if !edits.is_empty() {
        rendered = ndf::patch::splice(&rendered, edits)?;
    }
    ndf::patch::reidentify_ids(&rendered, &format!("{namespace}:{name}"))
}

fn capped(source: &str, base: &str, limit: f64) -> Result<Option<String>> {
    if field(source, "TirIndirect")?.is_some_and(|v| ndf::values::parse_scalar(v).value == true)
        || field(source, "MissileDescriptor")?.is_some_and(|v| !is_nil(v))
    {
        return Ok(None);
    }
    let mut edits = Vec::new();
    for f in ndf::read::direct_fields(source)?
        .into_iter()
        .filter(|f| matches!(f.name, "MaximumRangeGRU" | "MaximumRangeHelicopterGRU"))
    {
        let current = ndf::values::parse_scalar(&source[f.value.clone()])
            .value
            .as_f64();
        if let (Some(current), Some(original)) = (current, number(base, f.name)?) {
            let cap = limit.floor().max(original);
            if current > original && current > cap {
                edits.push(ndf::patch::Edit {
                    range: f.value,
                    text: cap.to_string(),
                });
            }
        }
    }
    if edits.is_empty() {
        Ok(None)
    } else {
        Ok(Some(ndf::patch::splice(source, edits)?))
    }
}

struct WeaponIndex<'a> {
    ammo: HashMap<&'a str, (&'static str, &'a str)>,
    managers: HashMap<&'a str, &'a str>,
}

/// Scans Ammunition, AmmunitionMissiles, and WeaponDescriptor once per snapshot
/// instead of re-parsing WeaponDescriptor multiple times.
fn index_weapons(files: &HashMap<String, String>) -> Result<WeaponIndex<'_>> {
    let mut ammo = HashMap::new();
    let mut managers = HashMap::new();
    for path in AMMO {
        let source = &files[path];
        for block in ndf::read::objects(source)? {
            if block.type_name == "TAmmunitionDescriptor"
                && let Some(name) = block.name
            {
                ammo.insert(name, (path, &source[block.span]));
            }
        }
    }
    let weapons_src = &files[WEAPONS];
    for block in ndf::read::objects(weapons_src)? {
        let Some(name) = block.name else { continue };
        match block.type_name {
            "TAmmunitionDescriptor" => {
                ammo.insert(name, (WEAPONS, &weapons_src[block.span]));
            }
            "TWeaponManagerModuleDescriptor" => {
                managers.insert(name, &weapons_src[block.span]);
            }
            _ => (),
        }
    }
    Ok(WeaponIndex { ammo, managers })
}

fn adapt(
    current: &HashMap<String, String>,
    base: &HashMap<String, String>,
    namespace: &str,
) -> Result<Vec<(String, String)>> {
    let cur = index_weapons(current)?;
    let orig = index_weapons(base)?;
    let mut additions: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut unit_edits = Vec::new();
    for unit in ndf::scan(&current[UNITS])?
        .into_iter()
        .filter(|b| b.type_name == "TEntityDescriptor")
    {
        let Some(unit_name) = unit.name else { continue };
        let unit_text = &current[UNITS][unit.span.clone()];
        // Fast pre-filter: skip ~92% of non-aircraft units before running the NDF field parser.
        if !unit_text.contains("AltitudeGRU") {
            continue;
        }
        let fields = ndf::read::fields(unit_text)?;
        let numeric = |name| {
            fields.iter().find(|f| f.name == name).and_then(|f| {
                ndf::values::parse_scalar(&unit_text[f.value.clone()])
                    .value
                    .as_f64()
            })
        };
        let (Some(altitude), Some(minimum)) = (numeric("AltitudeGRU"), numeric("AltitudeMinGRU"))
        else {
            continue;
        };
        if !altitude.is_finite() || !minimum.is_finite() || altitude <= minimum {
            continue;
        }
        // Leave a float32 margin at the engine's one-degree dive boundary.
        let limit = (altitude - minimum) / 1_f64.to_radians().tan() * 0.99999;
        let Some(modules) = fields.iter().find(|f| f.name == "ModulesDescriptors") else {
            continue;
        };
        for entry in ndf::read::entries(&unit_text[modules.value.clone()])? {
            let Some(manager_name) = reference(entry.text.trim()) else {
                continue;
            };
            let (Some(&manager), Some(&base_manager)) = (
                cur.managers.get(manager_name),
                orig.managers.get(manager_name),
            ) else {
                continue;
            };
            let mounts: Vec<_> = ndf::read::objects(manager)?
                .into_iter()
                .filter(|b| b.type_name == "TMountedWeaponDescriptor")
                .collect();
            let base_mounts: Vec<_> = ndf::read::objects(base_manager)?
                .into_iter()
                .filter(|b| b.type_name == "TMountedWeaponDescriptor")
                .collect();
            let mut edits = Vec::new();
            for (index, mount) in mounts.iter().enumerate() {
                let text = &manager[mount.span.clone()];
                let Some(ammunition_field) = ndf::read::direct_fields(text)?
                    .into_iter()
                    .find(|f| f.name == "Ammunition")
                else {
                    continue;
                };
                let value = text[ammunition_field.value.clone()].trim();
                let Some(base_mount) = base_mounts.get(index) else {
                    continue;
                };
                let Some(base_value) = field(&base_manager[base_mount.span.clone()], "Ammunition")?
                else {
                    continue;
                };
                let replacement = if let (Some(name), Some(base_name)) =
                    (reference(value), reference(base_value))
                {
                    let (Some(&(path, text)), Some(&(_, original))) =
                        (cur.ammo.get(name), orig.ammo.get(base_name))
                    else {
                        continue;
                    };
                    let Some(changed) = capped(text, original, limit)? else {
                        continue;
                    };
                    let clone = format!("WTO_Dive_{unit_name}_{name}");
                    additions.entry(path.into()).or_default().insert(
                        clone.clone(),
                        clone_descriptor(&changed, &clone, namespace)?,
                    );
                    format!("$/GFX/Weapon/{clone}")
                } else if is_inline_ammunition(value) && is_inline_ammunition(base_value) {
                    let Some(changed) = capped(value, base_value, limit)? else {
                        continue;
                    };
                    changed
                } else {
                    continue;
                };
                edits.push(ndf::patch::Edit {
                    range: mount.span.start + ammunition_field.value.start
                        ..mount.span.start + ammunition_field.value.end,
                    text: replacement,
                });
            }
            if edits.is_empty() {
                continue;
            }
            let clone = format!("WTO_Dive_{unit_name}_{manager_name}");
            additions.entry(WEAPONS.into()).or_default().insert(
                clone.clone(),
                clone_descriptor(&ndf::patch::splice(manager, edits)?, &clone, namespace)?,
            );
            unit_edits.push(ndf::patch::Edit {
                range: unit.span.start + modules.value.start + entry.span.start
                    ..unit.span.start + modules.value.start + entry.span.end,
                text: format!("$/GFX/Weapon/{clone}"),
            });
        }
    }
    let mut outputs = Vec::new();
    if !unit_edits.is_empty() {
        outputs.push((
            UNITS.into(),
            ndf::patch::splice(&current[UNITS], unit_edits)?,
        ));
    }
    for (path, blocks) in additions {
        outputs.push((
            path.clone(),
            format!(
                "{}\n{}",
                current[&path],
                blocks.into_values().collect::<Vec<_>>().join("\n")
            ),
        ));
    }
    Ok(outputs)
}

pub fn generate(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    let paths = [UNITS, WEAPONS, AMMO[0], AMMO[1]];
    let current = ctx.read_targets(&paths)?;
    let base = ctx.read_base_targets(&paths)?;
    // Keep the historical GUID namespace stable across patch ID refactors.
    const NAMESPACE: &str = "wto.compatibility.aircraft";
    let outputs = adapt(&current, &base, NAMESPACE)?;
    if !outputs.is_empty() {
        ctx.notice("Limited WTO-increased aircraft gun ranges using private weapon copies.")?;
    }
    outputs
        .into_iter()
        .map(|(path, text)| ctx.output_text(&path, text))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_named_and_commented_aircraft_ammunition_keeps_guided_and_indirect_behavior() {
        let base: HashMap<String, String> = HashMap::from([
            (UNITS.into(), "Plane is TEntityDescriptor(ModulesDescriptors = [TMovement(AltitudeGRU = 40 AltitudeMinGRU = 5), $/GFX/Weapon/Gun])".into()),
            (WEAPONS.into(), "Gun is TWeaponManagerModuleDescriptor(TurretDescriptorList = [TTurret(MountedWeaponDescriptorList = [TMountedWeaponDescriptor(Ammunition = InlineGun is TAmmunitionDescriptor(DescriptorId = GUID:{12345678-1234-1234-1234-123456789abc} MissileDescriptor = nil // no missile\n MaximumRangeGRU = 1500))])])".into()),
            (AMMO[0].into(), "".into()), (AMMO[1].into(), "".into()),
        ]);
        let mut current = base.clone();
        current.insert(WEAPONS.into(), base[WEAPONS].replace("1500", "4000"));
        let output: HashMap<_, _> = adapt(&current, &base, "wto.aircraft")
            .unwrap()
            .into_iter()
            .collect();
        let clone = ndf::scan(&output[WEAPONS])
            .unwrap()
            .into_iter()
            .find(|b| b.name.is_some_and(|name| name.starts_with("WTO_Dive_")))
            .unwrap();
        let clone = &output[WEAPONS][clone.span];
        assert!(clone.contains("MaximumRangeGRU = 2005"));
        assert!(!clone.contains("GUID:{12345678-1234-1234-1234-123456789abc}"));
        let mut seen_names = std::collections::HashSet::new();
        for obj in ndf::read::objects(&output[WEAPONS]).unwrap() {
            if let Some(obj_name) = obj.name {
                assert!(
                    seen_names.insert(obj_name),
                    "Duplicate symbol {obj_name} in WeaponDescriptor.ndf:\n{}",
                    output[WEAPONS]
                );
            }
        }
        for property in ["TirIndirect = True", "MissileDescriptor = ~/Guided"] {
            assert!(
                capped(
                    &format!("A is TAmmunitionDescriptor(MaximumRangeGRU = 4000 {property})"),
                    "A is TAmmunitionDescriptor(MaximumRangeGRU = 1500)",
                    2005.
                )
                .unwrap()
                .is_none()
            );
        }
    }

    #[test]
    fn low_aircraft_do_not_reduce_shared_ground_ammunition() {
        let mut base: HashMap<String, String> = HashMap::from([
            (UNITS.into(), "Plane is TEntityDescriptor(ModulesDescriptors = [TAirplaneMovementModuleDescriptor(AltitudeGRU = 40 AltitudeMinGRU = 5), $/GFX/Weapon/Gun])\nTank is TEntityDescriptor(ModulesDescriptors = [$/GFX/Weapon/Gun])".into()),
            (WEAPONS.into(), "Gun is TWeaponManagerModuleDescriptor(TurretDescriptorList = [TTurret(MountedWeaponDescriptorList = [TMountedWeaponDescriptor(Ammunition = $/GFX/Weapon/Round)])])".into()),
            (AMMO[0].into(), "Round is TAmmunitionDescriptor(DescriptorId = GUID:{12345678-1234-1234-1234-123456789abc} MaximumRangeGRU = 1500)".into()),
            (AMMO[1].into(), "".into()),
        ]);
        let mut current = base.clone();
        current
            .get_mut(AMMO[0])
            .unwrap()
            .replace_range(.., &base[AMMO[0]].replace("1500", "4000"));
        let outputs: HashMap<_, _> = adapt(&current, &base, "wto.aircraft")
            .unwrap()
            .into_iter()
            .collect();
        assert!(
            outputs[UNITS]
                .contains("Tank is TEntityDescriptor(ModulesDescriptors = [$/GFX/Weapon/Gun])")
        );
        assert!(outputs[AMMO[0]].contains("MaximumRangeGRU = 4000"));
        assert!(outputs[AMMO[0]].contains("MaximumRangeGRU = 2005"));
        for text in outputs.values() {
            ndf::validate(text).unwrap();
        }
        base = current;
        assert!(adapt(&base, &base, "wto.aircraft").unwrap().is_empty());
    }
}
