use std::collections::{BTreeMap, HashMap};

use ymb_sdk::{Result, failure, ndf};

use crate::{AMMO, MISSILES, UNITS, WEAPONS, editable_objects, is_ysm, reference};

fn number(src: &str, field: &ndf::Field<'_>) -> Option<f64> {
    ndf::values::parse_scalar(&src[field.value.clone()])
        .value
        .as_f64()
        .filter(|v| v.is_finite())
}

fn inline_ammo(raw: &str) -> Option<ndf::Block<'_>> {
    ndf::scan(raw)
        .ok()
        .and_then(|b| b.into_iter().next())
        .filter(|b| b.type_name == "TAmmunitionDescriptor" && b.body.is_some())
}

/// Extend a field-value end offset across a stale trailing `//` comment on the same line
/// (stopping before `\r` or `\n`) so dive-capped clones do not keep misleading WTO comments.
fn strip_trailing_comment_end(src: &str, value_end: usize) -> usize {
    let line_end = src[value_end..]
        .find('\n')
        .map_or(src.len(), |n| value_end + n);
    let tail = &src[value_end..line_end];
    if tail.trim_start().starts_with("//") {
        if line_end > value_end && src.as_bytes()[line_end - 1] == b'\r' {
            line_end - 1
        } else {
            line_end
        }
    } else {
        value_end
    }
}

fn capped(src: &str, base: &str, limit: f64) -> Result<Option<String>> {
    if src == base {
        return Ok(None);
    }
    let fields = ndf::read::direct_fields(src)?;
    if fields.iter().any(|f| match f.name {
        "TirIndirect" => ndf::values::parse_scalar(&src[f.value.clone()]).value == true,
        "MissileDescriptor" => !ndf::values::is_nil(&src[f.value.clone()]),
        _ => false,
    }) {
        return Ok(None);
    }
    let originals = ndf::read::direct_fields(base)?;
    let mut edits = Vec::new();
    for f in fields
        .into_iter()
        .filter(|f| matches!(f.name, "MaximumRangeGRU" | "MaximumRangeHelicopterGRU"))
    {
        let orig = originals
            .iter()
            .find(|old| old.name == f.name)
            .and_then(|old| number(base, old));
        if let (Some(cur), Some(orig)) = (number(src, &f), orig) {
            let cap = limit.floor().max(orig);
            if cur > cap {
                let end = strip_trailing_comment_end(src, f.value.end);
                edits.push(ndf::patch::Edit {
                    range: f.value.start..end,
                    text: cap.to_string(),
                });
            }
        }
    }
    (!edits.is_empty())
        .then(|| ndf::patch::splice(src, edits))
        .transpose()
}

struct WeaponIndex<'a> {
    ammo: HashMap<&'a str, (&'static str, &'a str)>,
    managers: HashMap<&'a str, &'a str>,
}

type Additions = BTreeMap<&'static str, BTreeMap<String, String>>;

impl WeaponIndex<'_> {
    fn stage_clone(
        &self,
        additions: &mut Additions,
        path: &'static str,
        name: &str,
        source: &str,
        namespace: &str,
    ) -> Result<()> {
        let conflict = || {
            failure(
                format!("WTO generated a duplicate descriptor '{name}'."),
                "Check that stacked mods do not declare the same private descriptor.",
            )
        };
        if self.ammo.contains_key(name) || self.managers.contains_key(name) {
            return Err(conflict());
        }
        let block = ndf::patch::clone_block(source, name, &format!("{namespace}:{name}"))?;
        // Multiple mounts may legitimately reference the same private copy.
        if let Some(existing) = additions.values().find_map(|blocks| blocks.get(name)) {
            return if *existing == block {
                Ok(())
            } else {
                Err(conflict())
            };
        }
        additions
            .entry(path)
            .or_default()
            .insert(name.into(), block);
        Ok(())
    }
}

fn index_file<'a>(
    path: &'static str,
    src: &'a str,
    ammo: &mut HashMap<&'a str, (&'static str, &'a str)>,
    managers: &mut HashMap<&'a str, &'a str>,
) -> Result<()> {
    for blk in ndf::scan(src)? {
        let Some(n) = blk.name.filter(|n| !is_ysm(n)) else {
            continue;
        };
        match blk.type_name {
            "TAmmunitionDescriptor" => {
                ammo.insert(n, (path, &src[blk.span]));
            }
            "TWeaponManagerModuleDescriptor" if path == WEAPONS => {
                managers.insert(n, &src[blk.span]);
            }
            _ => {}
        }
    }
    Ok(())
}

fn index_weapons<'a>(
    current: &'a HashMap<String, String>,
    base: &'a HashMap<String, String>,
) -> Result<(WeaponIndex<'a>, WeaponIndex<'a>)> {
    let mut cur_ammo = HashMap::new();
    let mut cur_managers = HashMap::new();
    let mut orig_ammo = HashMap::new();
    let mut orig_managers = HashMap::new();
    for path in [AMMO, MISSILES, WEAPONS] {
        let cur_src = &current[path];
        let base_src = &base[path];
        index_file(path, cur_src, &mut cur_ammo, &mut cur_managers)?;
        if cur_src == base_src {
            for (&k, &v) in cur_ammo.iter().filter(|(_, (p, _))| *p == path) {
                orig_ammo.insert(k, v);
            }
            if path == WEAPONS {
                orig_managers.clone_from(&cur_managers);
            }
        } else {
            index_file(path, base_src, &mut orig_ammo, &mut orig_managers)?;
        }
    }
    Ok((
        WeaponIndex {
            ammo: cur_ammo,
            managers: cur_managers,
        },
        WeaponIndex {
            ammo: orig_ammo,
            managers: orig_managers,
        },
    ))
}

pub fn adapt(
    current: &HashMap<String, String>,
    base: &HashMap<String, String>,
    namespace: &str,
) -> Result<Vec<(String, String)>> {
    if [AMMO, MISSILES, WEAPONS]
        .iter()
        .all(|&p| current[p] == base[p])
    {
        return Ok(Vec::new());
    }
    let (cur, orig) = index_weapons(current, base)?;
    let mut additions = Additions::new();
    let mut unit_edits = Vec::new();

    for unit in ndf::scan(&current[UNITS])?
        .into_iter()
        .filter(|b| b.type_name == "TEntityDescriptor")
    {
        let Some(unit_name) = unit.name.filter(|n| !is_ysm(n)) else {
            continue;
        };
        let unit_text = &current[UNITS][unit.span.clone()];
        // `AltitudeMinGRU` only appears on airplanes (unlike `AltitudeGRU`, which matches
        // `FlyingAltitudeGRU` on every helicopter).
        if !unit_text.contains("AltitudeMinGRU") {
            continue;
        }
        let direct = ndf::read::direct_fields(unit_text)?;
        let Some(modules) = direct.iter().find(|f| f.name == "ModulesDescriptors") else {
            continue;
        };
        let entries = ndf::read::entries(&unit_text[modules.value.clone()])?;
        let Some(movement) = entries
            .iter()
            .find(|e| e.text.contains("AltitudeMinGRU"))
            .map(|e| e.text)
        else {
            continue;
        };
        let move_fields = ndf::read::fields(movement)?;
        let num = |n| {
            move_fields
                .iter()
                .find(|f| f.name == n)
                .and_then(|f| number(movement, f))
        };
        let (Some(alt), Some(min_alt)) = (num("AltitudeGRU"), num("AltitudeMinGRU")) else {
            continue;
        };
        if alt <= min_alt {
            continue;
        }
        let limit = (alt - min_alt) / 1_f64.to_radians().tan() * 0.99999;

        for entry in &entries {
            let Some(mgr_name) = reference(entry.text) else {
                continue;
            };
            let (Some(&mgr), Some(&base_mgr)) =
                (cur.managers.get(mgr_name), orig.managers.get(mgr_name))
            else {
                continue;
            };
            let mounts: Vec<_> = editable_objects(mgr)?
                .filter(|b| b.type_name == "TMountedWeaponDescriptor")
                .collect();
            // Only inline values need positional matching against the base manager.
            let base_mounts: Vec<_> = if mgr.contains("TAmmunitionDescriptor") {
                editable_objects(base_mgr)?
                    .filter(|b| b.type_name == "TMountedWeaponDescriptor")
                    .collect()
            } else {
                Vec::new()
            };
            let mut edits = Vec::new();
            for (idx, mount) in mounts.iter().enumerate() {
                let text = &mgr[mount.span.clone()];
                let Some(af) = ndf::read::direct_fields(text)?
                    .into_iter()
                    .find(|f| f.name == "Ammunition")
                else {
                    continue;
                };
                let val = text[af.value.clone()].trim();
                let replacement = if let Some(n) = reference(val) {
                    // A stacked mod can insert or reorder mounts. Compare named references
                    // against the same descriptor, never the old occupant of this slot.
                    let (Some(&(path, atext)), Some(&(_, aorig))) =
                        (cur.ammo.get(n), orig.ammo.get(n))
                    else {
                        continue;
                    };
                    let Some(changed) = capped(atext, aorig, limit)? else {
                        continue;
                    };
                    let clone = format!("WTO_Dive_{unit_name}_{n}");
                    cur.stage_clone(&mut additions, path, &clone, &changed, namespace)?;
                    format!("$/GFX/Weapon/{clone}")
                } else if let Some(inline) = inline_ammo(val)
                    && !inline.name.is_some_and(is_ysm)
                    && mounts.len() == base_mounts.len()
                {
                    let original = &base_mgr[base_mounts[idx].span.clone()];
                    let Some(base_field) = ndf::read::direct_fields(original)?
                        .into_iter()
                        .find(|f| f.name == "Ammunition")
                    else {
                        continue;
                    };
                    let bval = &original[base_field.value];
                    if !inline_ammo(bval).is_some_and(|old| old.name == inline.name) {
                        continue;
                    }
                    let Some(changed) = capped(val, bval, limit)? else {
                        continue;
                    };
                    changed
                } else {
                    continue;
                };
                edits.push(ndf::patch::Edit {
                    range: mount.span.start + af.value.start..mount.span.start + af.value.end,
                    text: replacement,
                });
            }
            if edits.is_empty() {
                continue;
            }
            let clone = format!("WTO_Dive_{unit_name}_{mgr_name}");
            let spliced = ndf::patch::splice(mgr, edits)?;
            cur.stage_clone(&mut additions, WEAPONS, &clone, &spliced, namespace)?;
            unit_edits.push(ndf::patch::Edit {
                range: unit.span.start + modules.value.start + entry.span.start
                    ..unit.span.start + modules.value.start + entry.span.end,
                text: format!("$/GFX/Weapon/{clone}"),
            });
        }
    }

    let mut outputs = Vec::new();
    if !unit_edits.is_empty() {
        let spliced = ndf::patch::splice(&current[UNITS], unit_edits)?;
        ndf::validate(&spliced)?;
        outputs.push((UNITS.into(), spliced));
    }
    for (path, blocks) in additions {
        let original = &current[path];
        let needs_nl = !original.is_empty() && !original.ends_with('\n');
        let extra: usize = usize::from(needs_nl) + blocks.values().map(String::len).sum::<usize>();
        let mut result = String::with_capacity(original.len() + extra);
        result.push_str(original);
        if needs_nl {
            result.push('\n');
        }
        for block in blocks.into_values() {
            result.push_str(&block);
        }
        ndf::validate(&result)?;
        outputs.push((path.into(), result));
    }
    Ok(outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> HashMap<String, String> {
        HashMap::from([
            (UNITS.into(), "Plane is TEntityDescriptor(ModulesDescriptors = [TAirplaneMovementModuleDescriptor(AltitudeGRU = 40 AltitudeMinGRU = 5), $/GFX/Weapon/Gun])\nTank is TEntityDescriptor(ModulesDescriptors = [$/GFX/Weapon/Gun])".into()),
            (WEAPONS.into(), "Gun is TWeaponManagerModuleDescriptor(TurretDescriptorList = [TTurret(MountedWeaponDescriptorList = [TMountedWeaponDescriptor(Ammunition = $/GFX/Weapon/Round)])])".into()),
            (AMMO.into(), "Round is TAmmunitionDescriptor(DescriptorId = GUID:{12345678-1234-1234-1234-123456789abc} MaximumRangeGRU = 1500)".into()),
            (MISSILES.into(), String::new()),
        ])
    }

    #[test]
    fn low_aircraft_clones_private_gun_without_touching_shared_ground_weapon() {
        let base = fixture();
        let mut current = base.clone();
        current.insert(AMMO.into(), base[AMMO].replace("1500", "4000"));
        let res = adapt(&current, &base, "wto.compatibility.aircraft").unwrap();
        let res2 = adapt(&current, &base, "wto.compatibility.aircraft").unwrap();
        assert_eq!(res, res2);
        let out: HashMap<_, _> = res.into_iter().collect();
        assert!(
            out[UNITS]
                .contains("Tank is TEntityDescriptor(ModulesDescriptors = [$/GFX/Weapon/Gun])")
        );
        assert!(out[AMMO].contains("MaximumRangeGRU = 4000"));
        assert!(out[AMMO].contains("MaximumRangeGRU = 2005"));
        // Preserve the 2.1 generator's namespace and first-occurrence GUID.
        assert!(out[AMMO].contains("GUID:{35f48676-b7cf-8eb8-86f0-4b0c55233cba}"));
        assert_eq!(
            out[AMMO]
                .matches("12345678-1234-1234-1234-123456789abc")
                .count(),
            1
        );
        assert!(
            adapt(&base, &base, "wto.compatibility.aircraft")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn stacked_descriptors_keep_their_own_baseline_after_reordering() {
        let mut base = fixture();
        base.get_mut(AMMO)
            .unwrap()
            .push_str("\nOther is TAmmunitionDescriptor(MaximumRangeGRU = 5000)");
        let mut current = base.clone();
        current.insert(WEAPONS.into(), base[WEAPONS].replace("/Round", "/Other"));
        assert!(
            adapt(&current, &base, "wto.compatibility.aircraft")
                .unwrap()
                .is_empty()
        );
        current.insert(AMMO.into(), base[AMMO].replace("5000", "6000"));
        let out: HashMap<_, _> = adapt(&current, &base, "wto.compatibility.aircraft")
            .unwrap()
            .into_iter()
            .collect();
        assert!(
            out[AMMO]
                .contains("WTO_Dive_Plane_Other is TAmmunitionDescriptor(MaximumRangeGRU = 5000)")
        );
    }

    #[test]
    fn repeated_references_share_one_clone_but_existing_names_are_protected() {
        let base = fixture();
        let mut current = base.clone();
        current.insert(AMMO.into(), base[AMMO].replace("1500", "4000"));
        let mount = "TMountedWeaponDescriptor(Ammunition = $/GFX/Weapon/Round)";
        current.insert(
            WEAPONS.into(),
            base[WEAPONS].replace(mount, &format!("{mount}, {mount}")),
        );
        let out: HashMap<_, _> = adapt(&current, &base, "wto.compatibility.aircraft")
            .unwrap()
            .into_iter()
            .collect();
        assert_eq!(out[AMMO].matches("WTO_Dive_Plane_Round is").count(), 1);
        assert_eq!(out[WEAPONS].matches("/WTO_Dive_Plane_Round").count(), 2);
        current
            .get_mut(AMMO)
            .unwrap()
            .push_str("\nWTO_Dive_Plane_Round is TAmmunitionDescriptor()");
        let err = adapt(&current, &base, "wto.compatibility.aircraft").unwrap_err();
        assert!(err.reason.contains("WTO_Dive_Plane_Round"));
    }

    #[test]
    fn protected_units_and_references_do_not_create_private_copies() {
        for (source, protected) in [
            ("Plane", "Descriptor_Unit_YN_Plane"),
            ("Plane", "YS_Supply_Plane"),
            ("Plane", "YS_Doomsday_Plane"),
            ("Gun", "WeaponDescriptor_YC_Gun"),
            ("Round", "Ammo_YZ_Round"),
            ("Round", "Ammo_YS_Round"),
        ] {
            let mut base = fixture();
            for text in base.values_mut() {
                *text = text.replace(source, protected);
            }
            let mut current = base.clone();
            current.insert(AMMO.into(), base[AMMO].replace("1500", "4000"));
            assert!(
                adapt(&current, &base, "wto.compatibility.aircraft")
                    .unwrap()
                    .is_empty(),
                "{protected}"
            );
        }
    }

    #[test]
    fn inline_edits_require_matching_declarations() {
        let mut base = fixture();
        let inline = "Local is TAmmunitionDescriptor(MaximumRangeGRU = 1500)";
        base.insert(
            WEAPONS.into(),
            base[WEAPONS].replace("$/GFX/Weapon/Round", inline),
        );
        let mut current = base.clone();
        let changed = base[WEAPONS].replace("1500", "4000");
        current.insert(WEAPONS.into(), changed.replace("Local", "Different"));
        assert!(
            adapt(&current, &base, "wto.compatibility.aircraft")
                .unwrap()
                .is_empty()
        );
        current.insert(WEAPONS.into(), changed);
        let out: HashMap<_, _> = adapt(&current, &base, "wto.compatibility.aircraft")
            .unwrap()
            .into_iter()
            .collect();
        assert!(
            out[WEAPONS].contains(
                "WTO_Dive_Plane_Gun_Local is TAmmunitionDescriptor(MaximumRangeGRU = 2005)"
            )
        );
        assert!(!out.contains_key(AMMO));
    }

    #[test]
    fn indirect_missiles_helicopters_and_air_range_bypass_dive_capping() {
        let mut base = fixture();
        base.insert(
            UNITS.into(),
            "Helo is TEntityDescriptor(ModulesDescriptors = [THelicopterMovementModuleDescriptor(FlyingAltitudeGRU = 106 NearGroundFlyingAltitudeGRU = 17), $/GFX/Weapon/Gun])\n\
             Flat is TEntityDescriptor(ModulesDescriptors = [TAirplaneMovementModuleDescriptor(AltitudeGRU = 50 AltitudeMinGRU = 50), $/GFX/Weapon/Gun])\n\
             Plane is TEntityDescriptor(ModulesDescriptors = [TAirplaneMovementModuleDescriptor(AltitudeGRU = 40 AltitudeMinGRU = 5), $/GFX/Weapon/Gun])"
                .into(),
        );
        // TirIndirect and MissileDescriptor bypass dive capping completely.
        for extra in ["TirIndirect = True", "MissileDescriptor = ~/M"] {
            let mut b = base.clone();
            b.insert(
                AMMO.into(),
                format!("Round is TAmmunitionDescriptor({extra} MaximumRangeGRU = 1500)"),
            );
            let mut cur = b.clone();
            cur.insert(AMMO.into(), b[AMMO].replace("1500", "4000"));
            assert!(
                adapt(&cur, &b, "wto.compatibility.aircraft")
                    .unwrap()
                    .is_empty(),
                "{extra}"
            );
        }
        // Helicopter range is capped, air-to-air range stays uncapped, stale WTO comment is cleared,
        // and no double blank lines are emitted when appending clones.
        base.insert(
            AMMO.into(),
            "Round is TAmmunitionDescriptor(\n    MaximumRangeGRU = 1500\n    MaximumRangeHelicopterGRU = 1500\n    MaximumRangeAirplaneGRU = 1500\n)\n"
                .into(),
        );
        let mut current = base.clone();
        current.insert(
            AMMO.into(),
            "Round is TAmmunitionDescriptor(\n    MaximumRangeGRU = 4000 // WTO - range multiplied by 2x (was 1500)\n    MaximumRangeHelicopterGRU = 4000\n    MaximumRangeAirplaneGRU = 4000\n)\n"
                .into(),
        );
        let out: HashMap<_, _> = adapt(&current, &base, "wto.compatibility.aircraft")
            .unwrap()
            .into_iter()
            .collect();
        assert!(out[UNITS].contains("Helo is TEntityDescriptor(ModulesDescriptors = [THelicopterMovementModuleDescriptor(FlyingAltitudeGRU = 106 NearGroundFlyingAltitudeGRU = 17), $/GFX/Weapon/Gun])"));
        assert!(out[UNITS].contains("Flat is TEntityDescriptor(ModulesDescriptors = [TAirplaneMovementModuleDescriptor(AltitudeGRU = 50 AltitudeMinGRU = 50), $/GFX/Weapon/Gun])"));
        let (_, clone) = out[AMMO].split_once("export WTO_Dive_Plane_Round").unwrap();
        assert!(clone.contains("MaximumRangeGRU = 2005\n"));
        assert!(!clone.contains("WTO - range multiplied"));
        assert!(clone.contains("MaximumRangeHelicopterGRU = 2005\n"));
        assert!(clone.contains("MaximumRangeAirplaneGRU = 4000\n"));
        assert!(!out[AMMO].contains("\n\nexport WTO_Dive_"));
    }
}
