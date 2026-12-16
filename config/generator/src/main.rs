#![forbid(unsafe_code)]

mod aircraft;
mod compat;
mod weapons;

use std::collections::HashSet;

use ymb_sdk::{Context, GeneratedFile, GeneratorEntry, Result, ndf};

pub(crate) const UNITS: &str = "GameData/Generated/Gameplay/TacticalUnits.ndf";
pub(crate) const WEAPONS: &str = "GameData/Generated/Gameplay/Gfx/WeaponDescriptor.ndf";
pub(crate) const AMMO: &str = "GameData/Generated/Gameplay/Gfx/Ammunition.ndf";
pub(crate) const MISSILES: &str = "GameData/Generated/Gameplay/Gfx/AmmunitionMissiles.ndf";
pub(crate) const FLIGHT: &str = "GameData/Generated/Gameplay/Gfx/MissileDescriptors.ndf";
pub(crate) const CATEGORIES: &str =
    "GameData/Generated/Gameplay/Gfx/Enums/WeaponsMinMaxCategory.ndf";

pub(crate) const YSM_MARKERS: [&str; 6] =
    ["_YC_", "_YS_", "_YN_", "_YZ_", "YS_Supply", "YS_Doomsday"];

pub(crate) fn is_ysm(name: &str) -> bool {
    YSM_MARKERS.iter().any(|marker| name.contains(marker))
}

/// Extract a descriptor identifier from a `$/...`, `~/...`, or bare NDF reference.
pub(crate) fn reference(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    if ndf::values::is_nil(raw) {
        return None;
    }
    let name = if raw.starts_with("$/") || raw.starts_with("~/") {
        raw.rsplit_once('/')?.1
    } else {
        raw
    };
    (!name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
        .then_some(name)
}

/// Yield non-protected objects in source order alongside whether each block is top-level.
/// Protected YSM subtrees (including anonymous children) are skipped in one pass.
pub(crate) fn editable_objects_with_top(
    src: &str,
) -> Result<impl Iterator<Item = (ndf::Block<'_>, bool)>> {
    let mut protected_end = 0;
    let mut top_end = 0;
    Ok(ndf::read::objects(src)?
        .into_iter()
        .filter_map(move |block| {
            let is_top = block.span.start >= top_end;
            if is_top {
                top_end = block.span.end;
            }
            if block.span.start < protected_end {
                return None;
            }
            if block.name.is_some_and(is_ysm) {
                protected_end = block.span.end;
                return None;
            }
            Some((block, is_top))
        }))
}

pub(crate) fn editable_objects(src: &str) -> Result<impl Iterator<Item = ndf::Block<'_>>> {
    Ok(editable_objects_with_top(src)?.map(|(block, _)| block))
}

fn postprocess(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    let mut current = ctx.read_targets(&[UNITS, WEAPONS, AMMO, MISSILES, FLIGHT, CATEGORIES])?;
    let base = ctx.read_base_targets(&[WEAPONS, AMMO, MISSILES])?;
    let mut dirty: HashSet<String> = HashSet::new();

    let weapon_cfg = weapons::Config::from_vars(&ctx.variables)?;
    if let Some(updated_weapons) = weapons::adapt(&current[WEAPONS], &weapon_cfg)? {
        current.insert(WEAPONS.into(), updated_weapons);
        dirty.insert(WEAPONS.into());
    }

    for (path, text) in compat::extend(ctx, &current, &base)? {
        dirty.insert(path.clone());
        current.insert(path, text);
    }

    let air_changes = aircraft::adapt(&current, &base, "wto.compatibility.aircraft")?;
    if !air_changes.is_empty() {
        ctx.notice("Adjusted aircraft gun ranges to stay within dive limits.")?;
        for (path, text) in air_changes {
            dirty.insert(path.clone());
            current.insert(path, text);
        }
    }

    let mut out = Vec::new();
    for path in [UNITS, WEAPONS, AMMO, MISSILES, FLIGHT] {
        if dirty.contains(path) {
            out.push(ctx.output_text(path, &current[path])?);
        }
    }
    Ok(out)
}

fn main() {
    ymb_sdk::run(
        &[GeneratorEntry {
            name: "postprocess",
            generate: postprocess,
        }],
        &[],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_parses_paths_and_bare_names_without_matching_nil_or_inline() {
        assert_eq!(
            reference("$/GFX/Weapon/Ammo_Canon_AP"),
            Some("Ammo_Canon_AP")
        );
        assert_eq!(
            reference("~/Descriptor_Missile_X"),
            Some("Descriptor_Missile_X")
        );
        assert_eq!(reference("  Bare_Identifier  "), Some("Bare_Identifier"));
        assert_eq!(reference("nil"), None);
        assert_eq!(reference("$/GFX/Weapon/"), None);
        assert_eq!(reference("TEntityDescriptor(MaxSpeedGRU = 300)"), None);
    }

    #[test]
    fn ysm_markers_stay_in_sync_with_mod_config() {
        let mod_yaml = include_str!("../../mod.yaml");
        let line = mod_yaml
            .lines()
            .find(|l| l.trim_start().starts_with("protectedYsmMarkers:"))
            .expect("protectedYsmMarkers must exist in config/mod.yaml");
        let list = line
            .split_once('[')
            .and_then(|(_, rest)| rest.rsplit_once(']'))
            .expect("protectedYsmMarkers must be an inline YAML list")
            .0;
        let configured: Vec<&str> = list.split(',').map(str::trim).collect();
        assert_eq!(configured, YSM_MARKERS);
    }
}
