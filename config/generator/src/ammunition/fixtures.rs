use super::*;
use serde_json::json;
use ymb_sdk::ensure;

fn check() -> Result<()> {
    let rule = |field: &str, variable: &str| json!({"op":"bulk","match":{"conditions":[{"on":"type","is":"equals","value":"TAmmunitionDescriptor"}]},"edits":[{"field":field,"multiply":format!("${{tuning.{variable}}}")}]});
    let mut rules = rules::parse(AMMUNITION, &json!({"range":rule("MaximumRangeGRU","ammunitionRangeMultiplier"),"projectileSpeed":rule("ProjectileSpeedGRU","projectileSpeedMultiplier")}).to_string())?;
    let mut aa_cycle = rule("AimingTime", "aaLockTimeMultiplier");
    aa_cycle["match"] = json!({"conditions":[{"on":"name","is":"startsWith","value":"Ammo_SAM"}]});
    rules.extend(rules::parse(
        MISSILES,
        &json!({"range":rule("MaximumRangeGRU","missileRangeMultiplier"),"aaCycle":aa_cycle})
            .to_string(),
    )?);
    let mut flight_rule = rule("MaxSpeedGRU", "missileFlightMultiplier");
    flight_rule["match"] =
        json!({"conditions":[{"on":"name","is":"startsWith","value":"Descriptor_Missile_Other"}]});
    rules.extend(rules::parse(
        FLIGHT,
        &json!({"flight": flight_rule}).to_string(),
    )?);
    let variables = json!({"tuning":{"ammunitionRangeMultiplier":2,"projectileSpeedMultiplier":1.5,"missileRangeMultiplier":2,"aaLockTimeMultiplier":3,"missileFlightMultiplier":1.5}});
    let inputs: HashMap<String, String> = HashMap::from([
        (format!("{GFX}/Enums/WeaponsMinMaxCategory.ndf"), "MinMax_AutocanonHE is 41\nMinMax_SAM is 52\nMinMax_ATGM is 63".into()),
        (format!("{GFX}/Ammunition.ndf"), "Ammo_Custom is TAmmunitionDescriptor(MinMaxCategory = 41 MaximumRangeGRU = 100)\nAmmo_Protected is TAmmunitionDescriptor(MinMaxCategory = 63 MissileDescriptor = ~/Descriptor_Missile_Other)\nAmmo_Reference is TAmmunitionDescriptor(MinMaxCategory = 63 MissileDescriptor = ~/Descriptor_Missile_ATGM_Inline)".into()),
        (format!("{GFX}/AmmunitionMissiles.ndf"), "Decooked_SAM is TAmmunitionDescriptor(MinMaxCategory = 52 MaximumRangeGRU = 200 AimingTime = 2 TimeBetweenTwoShots = 3 MissileDescriptor = ~/Missile_SAM)\nWrapper is T(Items = [Ammo_SAM_Inline is TAmmunitionDescriptor(MinMaxCategory = 52 MaximumRangeGRU = 150 AimingTime = 1 MissileDescriptor = ~/Missile_SAM)])".into()),
        (format!("{GFX}/MissileDescriptors.ndf"), "CustomFlight is TEntityDescriptor(ModulesDescriptors = [TMovement(MaxSpeedGRU = 100 MaxAccelerationGRU = 20)])\nDescriptor_Missile_Other is TEntityDescriptor(MaxSpeedGRU = 120)\nWrapper is T(Items = [Descriptor_Missile_ATGM_Inline is TEntityDescriptor(MaxSpeedGRU = 130)])".into()),
        (format!("{GFX}/WeaponDescriptor.ndf"), r#"Weapon is TWeaponManagerModuleDescriptor(Ammunition = [
            TAmmunitionDescriptor(MinMaxCategory = 41 // MissileDescriptor is only a comment
                MaximumRangeGRU = 100 ProjectileSpeedGRU = 200 Arme = TDamageTypeRTTI(Family = CustomDamageFamily Index = 5)),
            TAmmunitionDescriptor(MinMaxCategory = 410 MaximumRangeGRU = 100),
            TAmmunitionDescriptor(MinMaxCategory = MinMax_ATGM MaximumRangeGRU = 300 MissileDescriptor = ~/CustomFlight),
            TAmmunitionDescriptor(MinMaxCategory = 63 MaximumRangeGRU = 300 MissileDescriptor = TEntityDescriptor(ModulesDescriptors = [TMovement(MaxSpeedGRU = 100 MaxAccelerationGRU = 20)])),
            TAmmunitionDescriptor(MinMaxCategory = 63 MaximumRangeGRU = 300
                MissileDescriptor = InlineFlight is TEntityDescriptor(MaxSpeedGRU = 160)
                Visual = TEntityDescriptor(MaxSpeedGRU = 500)),
            TAmmunitionDescriptor(MinMaxCategory = 41 MaximumRangeGRU = 100 TirIndirect = True),
            TAmmunitionDescriptor(MinMaxCategory = 41 MaximumRangeGRU = 100 TirIndirect = true),
        ])
        WeaponDescriptor_YC_Illegal is TWeaponManagerModuleDescriptor(Ammunition = TAmmunitionDescriptor(MinMaxCategory = 41 MaximumRangeGRU = 999))
        Decooked_CustomGun is TAmmunitionDescriptor(MinMaxCategory = 41 MaximumRangeGRU = 100 ProjectileSpeedGRU = 200)"#.into()),
    ]);
    let identity = ndf::operation::Identity {
        mod_id: "wto".into(),
        patch_id: "compatibility".into(),
        ..Default::default()
    };
    let results: HashMap<_, _> = extend(&inputs, &rules, &variables, &identity)?
        .into_iter()
        .collect();
    let weapons = &results[&format!("{GFX}/WeaponDescriptor.ndf")];
    let ranges = ndf::read::objects(weapons)?
        .into_iter()
        .filter(|block| block.type_name == "TAmmunitionDescriptor")
        .map(|block| {
            let text = &weapons[block.span];
            Ok(
                field(text, &ndf::read::direct_fields(text)?, "MaximumRangeGRU")
                    .unwrap()
                    .to_owned(),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let definitions =
        ndf::read::numeric_definitions(&inputs[&format!("{GFX}/Enums/WeaponsMinMaxCategory.ndf")])?;
    ensure(
        ranges
            == [
                "200", "100", "600", "600", "600", "100", "100", "999", "200",
            ]
            && !results.contains_key(&format!("{GFX}/Ammunition.ndf"))
            && results[&format!("{GFX}/AmmunitionMissiles.ndf")].contains("MaximumRangeGRU = 200")
            && results[&format!("{GFX}/AmmunitionMissiles.ndf")].contains("AimingTime = 6")
            && results[&format!("{GFX}/AmmunitionMissiles.ndf")]
                .contains("MaximumRangeGRU = 300 AimingTime = 3")
            && results[&format!("{GFX}/MissileDescriptors.ndf")].contains("MaxSpeedGRU = 150")
            && results[&format!("{GFX}/MissileDescriptors.ndf")]
                .contains("Descriptor_Missile_Other is TEntityDescriptor(MaxSpeedGRU = 120)")
            && results[&format!("{GFX}/MissileDescriptors.ndf")]
                .contains("Descriptor_Missile_ATGM_Inline is TEntityDescriptor(MaxSpeedGRU = 195)")
            && weapons.contains("Family = CustomDamageFamily Index = 5")
            && weapons.contains("MaxSpeedGRU = 150")
            && weapons.contains("InlineFlight is TEntityDescriptor(MaxSpeedGRU = 240)")
            && weapons.contains("Visual = TEntityDescriptor(MaxSpeedGRU = 500)")
            && weapons.contains("ProjectileSpeedGRU = 300")
            && category_name(Some("410"), &definitions).is_none()
            && category_name(Some("~/MinMax_SAM"), &definitions).as_deref() == Some("SAM")
            && generic_tunings(Some("AutocanonHE"), None, false, true).is_empty()
            && !generic_tunings(Some("Mortier"), None, false, false).contains(&"suppression")
            && generic_tunings(Some("Mortier"), None, false, true).contains(&"suppression")
            && !generic_tunings(Some("Gatling"), Some("Ammo_GatlingAir_GAU8"), false, false)
                .contains(&"aaCycle")
            && !generic_tunings(
                Some("Gatling"),
                Some("Ammo_Pod_GUV_Gatling_7_62mm"),
                false,
                false,
            )
            .contains(&"aaCycle")
            && !generic_tunings(Some("Gatling"), Some("Ammo_Gun_20mm_avion"), false, false)
                .contains(&"aaCycle")
            && generic_tunings(Some("Gatling"), Some("Ammo_Gatling_20mm"), false, false)
                .contains(&"aaCycle"),
        format!("Custom ammunition selection or scaling failed: {ranges:?}"),
        "Keep canonical ammunition, exact categories, indirect-fire exclusions, and protected YSM weapons intact.",
    )
}

#[test]
fn compatibility_never_retunes_native_named_ammunition() {
    let rule = |field| json!({"op":"bulk","match":{"conditions":[{"on":"name","is":"startsWith","value":"Ammo_Original"}]},"edits":[{"field":field,"multiply":2}]});
    let rules = rules::parse(
        AMMUNITION,
        &json!({"range":rule("MaximumRangeGRU"),"projectileSpeed":rule("ProjectileSpeedGRU")})
            .to_string(),
    )
    .unwrap();
    let inputs = FILES
        .into_iter()
        .map(|file| (format!("{GFX}/{file}"), String::new()))
        .chain([(
            format!("{GFX}/Enums/WeaponsMinMaxCategory.ndf"),
            "MinMax_AutocanonHE is 41".into(),
        )])
        .collect::<HashMap<_, _>>();
    let mut inputs = inputs;
    inputs.insert(format!("{GFX}/{}", AMMUNITION.file), "Ammo_Renamed is TAmmunitionDescriptor(MinMaxCategory = 41 MaximumRangeGRU = 100 ProjectileSpeedGRU = 40)".into());
    let identity = ndf::operation::Identity::default();
    assert!(
        extend(&inputs, &rules, &json!({}), &identity)
            .unwrap()
            .is_empty()
    );
    let path = format!("{GFX}/{}", AMMUNITION.file);
    inputs.insert(
            path.clone(),
            "Ammo_Original is TAmmunitionDescriptor(MaximumRangeGRU = 200 ProjectileSpeedGRU = 80)\n\
             Wrapper is T(Items = [Ammo_OriginalInline is TAmmunitionDescriptor(MaximumRangeGRU = 100 ProjectileSpeedGRU = 40)])"
                .into(),
        );
    let outputs: HashMap<_, _> = extend(&inputs, &rules, &json!({}), &identity)
        .unwrap()
        .into_iter()
        .collect();
    assert_eq!(outputs[&path].matches("MaximumRangeGRU = 200").count(), 2);
    assert_eq!(outputs[&path].matches("ProjectileSpeedGRU = 80").count(), 2);
}
#[test]
fn custom_ammunition_covers_inline_hoisted_protected_and_missile_cases() {
    check().unwrap();
}
#[test]
fn custom_missile_matching_non_missile_name_never_double_scales() {
    let mut ammo_range = json!({"op":"bulk","match":{"conditions":[{"on":"name","is":"startsWith","value":"Ammo_RocketAir"}]},"edits":[{"field":"MaximumRangeGRU","multiply":2}]});
    ammo_range["expect"] = json!({"minBlocks": 1});
    let missile_range = json!({"op":"bulk","match":{"conditions":[{"on":"type","is":"equals","value":"TAmmunitionDescriptor"}]},"edits":[{"field":"MaximumRangeGRU","multiply":2}]});
    let mut rules = rules::parse(AMMUNITION, &json!({"range": ammo_range}).to_string()).unwrap();
    rules.extend(rules::parse(MISSILES, &json!({"range": missile_range}).to_string()).unwrap());
    let mut inputs: HashMap<_, _> = FILES
        .into_iter()
        .map(|f| (format!("{GFX}/{f}"), String::new()))
        .chain([(
            format!("{GFX}/Enums/WeaponsMinMaxCategory.ndf"),
            "MinMax_AGM is 64".into(),
        )])
        .collect();
    let wpath = format!("{GFX}/WeaponDescriptor.ndf");
    inputs.insert(
            wpath.clone(),
            "W is T(A = Ammo_RocketAir_Guided is TAmmunitionDescriptor(MinMaxCategory = 64 MaximumRangeGRU = 100 MissileDescriptor = ~/M))".into(),
        );
    let outputs: HashMap<_, _> = extend(&inputs, &rules, &json!({}), &Default::default())
        .unwrap()
        .into_iter()
        .collect();
    // Scaled 2x once (200), NOT 4x (400)!
    assert!(
        outputs[&wpath].contains("MaximumRangeGRU = 200"),
        "{}",
        outputs[&wpath]
    );
}

#[test]
fn numeric_categories_reject_ambiguous_aliases() {
    let definitions =
        serde_json::from_value(json!({"MinMax_AutocanonHE":41,"MinMax_SAM":41})).unwrap();
    assert_eq!(category_name(Some("41"), &definitions), None);
    assert_eq!(
        category_name(Some("MinMax_SAM"), &definitions).as_deref(),
        Some("SAM")
    );
}

#[test]
fn sead_flights_partial_named_matches_and_allow_no_change_work_end_to_end() {
    let mut rules = rules::parse(
        AMMUNITION,
        &json!({
            "range": {
                "op": "bulk",
                "match": {"conditions": [{"on": "name", "is": "endsWith", "value": "Direct"}]},
                "edits": [{"field": "MaximumRangeGRU", "multiply": 2}]
            },
            "projectileSpeed": {
                "op": "bulk",
                "match": {"conditions": [{"on": "name", "is": "startsWith", "value": "Ammo_AutoCanon"}]},
                "edits": [{"field": "ProjectileSpeedGRU", "multiply": 1.5}]
            },
            "noop": {
                "op": "bulk",
                "allowNoChange": "already at target value",
                "match": {"conditions": [{"on": "name", "is": "equals", "value": "Custom_Noop"}]},
                "edits": [{"field": "MaximumRangeGRU", "set": 100}]
            }
        })
        .to_string(),
    )
    .unwrap();
    rules.extend(
        rules::parse(
            MISSILES,
            include_str!("../../../patch/combat/ammunition-missiles/rules.json"),
        )
        .unwrap(),
    );
    rules.extend(
        rules::parse(
            FLIGHT,
            &json!({
                "flight": {
                    "op": "bulk",
                    "match": {"conditions": [{"on": "name", "is": "startsWith", "value": "Descriptor_Missile_ATGM"}]},
                    "edits": [{"field": "MaxSpeedGRU", "multiply": 1.5}]
                }
            })
            .to_string(),
        )
        .unwrap(),
    );
    let variables = json!({
        "modTag": "WTO",
        "multipliers": {"range": 1, "timing": 1},
        "tuning": {"missileRangeMultiplier": 1, "aaLockTimeMultiplier": 1, "aaCycleTimeMultiplier": 1}
    });
    let inputs: HashMap<String, String> = HashMap::from([
        (
            format!("{GFX}/Enums/WeaponsMinMaxCategory.ndf"),
            "MinMax_AutocanonHE is 1\nMinMax_SEAD is 23".into(),
        ),
        (
            format!("{GFX}/Ammunition.ndf"),
            "Custom_Autocanon_Direct is TAmmunitionDescriptor(MinMaxCategory = 1 MaximumRangeGRU = 100 ProjectileSpeedGRU = 200)".into(),
        ),
        (
            format!("{GFX}/AmmunitionMissiles.ndf"),
            "Custom_SEAD_Missile is TAmmunitionDescriptor(MinMaxCategory = 23 MaximumRangeGRU = 400 MissileDescriptor = ~/Custom_SEAD_Flight)\nAmmo_YZ_Spore is TAmmunitionDescriptor(MinMaxCategory = 23 MaximumRangeGRU = 150 MissileDescriptor = ~/SporeFlight)".into(),
        ),
        (
            format!("{GFX}/MissileDescriptors.ndf"),
            "Custom_SEAD_Flight is TEntityDescriptor(MaxSpeedGRU = 100)\nSporeFlight is TEntityDescriptor(MaxSpeedGRU = 80)".into(),
        ),
        (
            format!("{GFX}/WeaponDescriptor.ndf"),
            "W is T(Items = [Custom_Inline_Direct is TAmmunitionDescriptor(MinMaxCategory = 1 MaximumRangeGRU = 100 ProjectileSpeedGRU = 200), Custom_Noop is TAmmunitionDescriptor(MaximumRangeGRU = 100)])".into(),
        ),
    ]);
    let definitions =
        ndf::read::numeric_definitions(&inputs[&format!("{GFX}/Enums/WeaponsMinMaxCategory.ndf")])
            .unwrap();
    let extended = Extender::new(definitions, &rules, &variables, &Default::default())
        .run(&inputs)
        .unwrap();
    let files: HashMap<_, _> = extended.files.into_iter().collect();
    // Top-level `Ammunition.ndf` skips already-applied `range` while still applying generic `projectileSpeed`.
    let ammo = &files[&format!("{GFX}/Ammunition.ndf")];
    assert!(ammo.contains("MaximumRangeGRU = 100"), "{ammo}");
    assert!(ammo.contains("ProjectileSpeedGRU = 300"), "{ammo}");
    // Inline `WeaponDescriptor.ndf` applies both matched `range` and generic `projectileSpeed`.
    let weapons = &files[&format!("{GFX}/WeaponDescriptor.ndf")];
    assert!(weapons.contains("MaximumRangeGRU = 200"), "{weapons}");
    assert!(weapons.contains("ProjectileSpeedGRU = 300"), "{weapons}");
    // `allowNoChange` prevented a spurious W8 notice on `Custom_Noop`.
    assert!(extended.notices.is_empty(), "{:?}", extended.notices);
    // SEAD flight was scaled while protected `Ammo_YZ_Spore` flight was untouched.
    let flights = &files[&format!("{GFX}/MissileDescriptors.ndf")];
    assert!(flights.contains("Custom_SEAD_Flight is TEntityDescriptor(MaxSpeedGRU = 150)"));
    assert!(flights.contains("SporeFlight is TEntityDescriptor(MaxSpeedGRU = 80)"));
    // `ammunition-missiles/rules.json` leaves `Ammo_YZ_*` untouched.
    let missile_range = &rules
        .iter()
        .find(|r| r.source == MISSILES && r.name == "range")
        .unwrap()
        .matcher;
    assert!(
        !ndf::patch::matches(
            "",
            Some("Ammo_YZ_Spore"),
            "TAmmunitionDescriptor",
            missile_range
        )
        .unwrap()
    );
}
