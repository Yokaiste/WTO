# WTO Agent Rules

## Scope & Safety
- WTO (`id: wto`, `priority: 20`, `allowLayering: true`) owns its tactical balance rules; YMB supplies the builder and `ymb-sdk`.
- Edit authored files under `config/` only; never edit previews or live `GameData/`/`CommonData/`. Never commit/push/sync without authorization.
- Preserve [LICENSE](LICENSE) (MIT, owner ShadowofChernobyl), [NOTICE](NOTICE), `wto.ysm_branding` patch ID, deterministic `reidentify_ids` namespace (`wto.compatibility.aircraft`), and all player-facing `multipliers.*` / `tuning.*` keys in `config/mod.yaml`.

## Architecture
- Config format is `configVersion: 4`. All player-facing `multipliers.*`, `tuning.*`, `compatibility.*`, and `protectedYsmMarkers` defaults live in `config/mod.yaml`.
- Three flat patches under `config/patch/`:
  - `units.patch.yaml` (`wto.units`): vehicle stun packs (`DamageLevels.ndf`), EW/MP capacities (`CapaciteList.ndf`), and single-pass unit movement, supply, and vision/SEAD (`TacticalUnits.ndf`).
  - `combat.patch.yaml` (`wto.combat`): single-source-of-truth `variables.rules` and `variables.scales` shared by declarative bulk operations (`Ammunition.ndf`, `AmmunitionMissiles.ndf`, `MissileDescriptors.ndf`, non-APS `WeaponDescriptor.ndf`) and the single-pass Rust `postprocess` generator (`weapons` + `compat` + `aircraft`).
  - `branding.patch.yaml` (`wto.ysm_branding`): pure declarative `localisation:` (`optional: true`, `updateExistingOnly: true`, `requireTogether: [[YSMTIT, YSMMT]]`).
- Protect YSM descriptors via `protectedYsmMarkers` (`_YC_`, `_YS_`, `_YN_`, `_YZ_`, `YS_Supply`, `YS_Doomsday`) in every declarative matcher (`notContains` / `exclude`) and in `main.rs::YSM_MARKERS`.
- `config/generator/Cargo.toml` is gitignored and auto-generated from `config/generator/generator.toml` by `YMB generators --mod wto`; keep `config/generator/Cargo.lock` tracked in git and updated when dependencies change (CI enforces `--locked`).

## Verification
```powershell
..\..\dist\YMB.exe generators --mod wto
cargo fmt --manifest-path config/generator/Cargo.toml --check
cargo clippy --manifest-path config/generator/Cargo.toml --all-targets --locked -- -D warnings
cargo test --manifest-path config/generator/Cargo.toml --all-targets --locked
```
From `YMB/`: verify `.\dist\YMB.exe build --mod wto --require-all --json` and `.\dist\YMB.exe build --mod ysm --mod wto --require-all --json`.
