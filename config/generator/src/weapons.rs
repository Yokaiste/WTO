use crate::{editable_objects, is_ysm, reference};
use serde_json::Value;
use std::collections::BTreeMap;
use ymb_sdk::{Result, failure, ndf};

pub struct Config {
    pub smoke_salvos: u64,
    pub trophy_scale: f64,
}

impl Config {
    pub fn from_vars(vars: &Value) -> Result<Self> {
        let smoke = vars
            .pointer("/scales/smokeSalvos")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .ok_or_else(|| {
                failure(
                    "Missing or invalid scales.smokeSalvos.",
                    "Check variables.scales in config/patch/combat.patch.yaml.",
                )
            })?;
        let trophy_scale = vars
            .pointer("/scales/trophyMultiplier")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .ok_or_else(|| {
                failure(
                    "Missing or invalid scales.trophyMultiplier.",
                    "Check variables.scales in config/patch/combat.patch.yaml.",
                )
            })?;
        Ok(Self {
            smoke_salvos: smoke.round() as u64,
            trophy_scale,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotKind {
    Smoke,
    Aps,
}

fn mount_ammo_name(raw: &str) -> Option<&str> {
    reference(raw).or_else(|| ndf::scan(raw).ok()?.into_iter().next()?.name)
}

fn parse_box_index(raw: &str) -> Option<usize> {
    let val = ndf::values::parse_scalar(raw).value.as_f64()?;
    (val.is_finite() && val >= 0.0 && val.fract() == 0.0).then_some(val as usize)
}

/// Update `Salves` entries for vehicles carrying Drozd (`Ammo_AutoDefense_AntiATGM*`)
/// or external APS (`Ammo_APS*`) launchers by resolving each mount's exact `AmmoBoxIndex`.
pub fn adapt(src: &str, cfg: &Config) -> Result<Option<String>> {
    let mut edits = Vec::new();
    for blk in ndf::scan(src)? {
        if blk.type_name != "TWeaponManagerModuleDescriptor" || blk.name.is_some_and(is_ysm) {
            continue;
        }
        let text = &src[blk.span.clone()];
        if !text.contains("Ammo_APS") && !text.contains("Ammo_AutoDefense_AntiATGM") {
            continue;
        }
        let direct = ndf::read::direct_fields(text)?;
        let Some(salves_field) = direct.iter().find(|f| f.name == "Salves") else {
            continue;
        };
        let salve_entries = ndf::read::entries(&text[salves_field.value.clone()])?;
        if salve_entries.is_empty() {
            continue;
        }

        let mut slots: BTreeMap<usize, SlotKind> = BTreeMap::new();
        for mount in editable_objects(text)?.filter(|b| b.type_name == "TMountedWeaponDescriptor") {
            let mtext = &text[mount.span.clone()];
            let mfields = ndf::read::direct_fields(mtext)?;
            let Some(ammo_field) = mfields.iter().find(|f| f.name == "Ammunition") else {
                continue;
            };
            let Some(ammo_name) = mount_ammo_name(&mtext[ammo_field.value.clone()]) else {
                continue;
            };
            if is_ysm(ammo_name) {
                continue;
            }
            let Some(idx_field) = mfields.iter().find(|f| f.name == "AmmoBoxIndex") else {
                continue;
            };
            let Some(idx) = parse_box_index(&mtext[idx_field.value.clone()]) else {
                continue;
            };
            if idx >= salve_entries.len() {
                continue;
            }
            if ammo_name == "Ammo_SMOKE_Vehicle_Grenadex8" {
                slots.entry(idx).or_insert(SlotKind::Smoke);
            } else if ammo_name.starts_with("Ammo_APS")
                || ammo_name.starts_with("Ammo_AutoDefense_AntiATGM")
            {
                slots.insert(idx, SlotKind::Aps);
            }
        }

        let salves_base = blk.span.start + salves_field.value.start;
        for (idx, kind) in slots {
            let entry = &salve_entries[idx];
            let Some(cur) = ndf::values::parse_scalar(entry.text)
                .value
                .as_f64()
                .filter(|v| v.is_finite())
            else {
                continue;
            };
            let desired = match kind {
                SlotKind::Smoke => cfg.smoke_salvos,
                SlotKind::Aps => (cur * cfg.trophy_scale).round().max(0.0) as u64,
            };
            if cur.fract() == 0.0 && cur >= 0.0 && cur as u64 == desired {
                continue;
            }
            edits.push(ndf::patch::Edit {
                range: salves_base + entry.span.start..salves_base + entry.span.end,
                text: desired.to_string(),
            });
        }
    }

    if edits.is_empty() {
        return Ok(None);
    }
    let out = ndf::patch::splice(src, edits)?;
    ndf::validate(&out)?;
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "\
export WeaponDescriptor_T55AMD_SOV is TWeaponManagerModuleDescriptor
(
    Salves = [39, 6, 65, 1, 1,]
    TurretDescriptorList = [
        TTurretUnitDescriptor(MountedWeaponDescriptorList = [
            TMountedWeaponDescriptor(AmmoBoxIndex = 4 Ammunition = $/GFX/Weapon/Ammo_SMOKE_Vehicle_Grenadex8),
            TMountedWeaponDescriptor(AmmoBoxIndex = 3 Ammunition = $/GFX/Weapon/Ammo_AutoDefense_AntiATGM),
        ])
    ]
)
export WeaponDescriptor_Mod_APS is TWeaponManagerModuleDescriptor
(
    Salves = [40, 1, 10, 2, 99,]
    TurretDescriptorList = [
        TTurretUnitDescriptor(MountedWeaponDescriptorList = [
            TMountedWeaponDescriptor(AmmoBoxIndex = 1 Ammunition = $/GFX/Weapon/Ammo_SMOKE_Vehicle_Grenadex8),
            TMountedWeaponDescriptor(AmmoBoxIndex = 3 Ammunition = $/GFX/Weapon/Ammo_APS_Trophy),
            TMountedWeaponDescriptor(AmmoBoxIndex = 4 Ammunition = $/GFX/Weapon/Ammo_HMG_12_7),
        ])
    ]
)
";

    #[test]
    fn drozd_and_external_aps_resolve_dynamic_ammo_box_indices() {
        let default_cfg = Config {
            smoke_salvos: 3,
            trophy_scale: 1.0,
        };
        let out = adapt(FIXTURE, &default_cfg).unwrap().unwrap();
        assert!(out.contains("Salves = [39, 6, 65, 1, 3,]"));
        assert!(out.contains("Salves = [40, 3, 10, 2, 99,]"));
        assert!(adapt(&out, &default_cfg).unwrap().is_none());

        let boosted = Config {
            smoke_salvos: 3,
            trophy_scale: 2.0,
        };
        let out2 = adapt(FIXTURE, &boosted).unwrap().unwrap();
        assert!(out2.contains("Salves = [39, 6, 65, 2, 3,]"));
        assert!(out2.contains("Salves = [40, 3, 10, 4, 99,]"));
    }

    #[test]
    fn protected_ysm_aps_descriptors_are_untouched() {
        let protected = FIXTURE
            .replace("WeaponDescriptor_T55AMD_SOV", "WeaponDescriptor_YS_Test")
            .replace("WeaponDescriptor_Mod_APS", "WeaponDescriptor_YC_Test");
        let cfg = Config {
            smoke_salvos: 3,
            trophy_scale: 2.0,
        };
        assert!(adapt(&protected, &cfg).unwrap().is_none());
    }
}
