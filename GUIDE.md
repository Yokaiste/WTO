# Customize WTO

| Previous | You are here | Next |
| --- | --- | --- |
| [WTO overview](https://github.com/Yokaiste/WTO) | Customize WTO | [YMB documentation](https://github.com/Yokaiste/YMB/blob/master/docs/README.md) |

Just want default WTO? [Subscribe on Steam](https://steamcommunity.com/sharedfiles/filedetails/?id=3387658237) and activate it in WARNO. Use the steps below when you want to tune multipliers or toggle features yourself.

## 1. Install locally (zero coding needed)

1. Open PowerShell in `WARNO/Mods/` and create a fresh mod folder: `.\CreateNewMod.bat MyWTO`
2. Download `Deploy-WTO.exe` from [WTO Releases](https://github.com/Yokaiste/WTO/releases/latest), drop it inside `MyWTO/` (beside `GameData/` and `GenerateMod.bat`), and double-click it.
3. Say **N** for WTO alone, or **Y** to install **YSM + WTO** together.
4. Run `GenerateMod.bat` in `MyWTO/` and activate **MyWTO** in WARNO's Mod Center.

*(No Rust or Git needed. If `CreateNewMod.bat` complains about Python, follow `WARNO/Mods/ReadMe.txt`.)*

## 2. Tweak your settings

Edit `MyWTO/YMB/.ymb/config.yaml` (your personal overrides — kept when updating with `--preserve-user-data`). All multipliers default to `1.0` and scale WTO's balance values:

```yaml
version: 3
mods:
  wto:
    variables:
      multipliers:
        range: 0.9        # -10% all WTO ranges (also: speed, vision, supply, timing, dispersion, suppression, ammunition)
      tuning:
        projectileSpeedMultiplier: 1.1
        fuelEnduranceMultiplier: 0.5
        groundSpeedMultiplier: 1.15
    patches:
      wto.ysm_branding:
        enabled: false    # optional: keep YSM's menu title when stacking YSM + WTO
```

Browse `config/ymb.mod.yaml` for the full list of `tuning.*` knobs, or run `.\YMB.exe list --mod wto` to see every patch ID.

## 3. Rebuild & play

Double-click `YMB/YMB.exe` (pick **build → sync** with arrows), or run from `MyWTO/YMB/`:

| Setup | Preview | Apply |
| --- | --- | --- |
| **WTO alone** | `.\YMB.exe build --mod wto` | `.\YMB.exe sync --mod wto --yes` |
| **YSM + WTO** | `.\YMB.exe build --mod ysm --mod wto` | `.\YMB.exe sync --mod ysm --mod wto --yes` |

Then run `GenerateMod.bat` in `MyWTO/` so WARNO compiles your changes.

## 4. Update or undo

- **Update while keeping your settings:** run `.\Deploy-WTO.exe --preserve-user-data` in `MyWTO/`, then `GenerateMod.bat`.
- **Undo back to vanilla:** run `.\YMB.exe recover --mod wto --yes` (or `--mod ysm --mod wto`) inside `YMB/`, then `GenerateMod.bat`.
- **Stacking with third-party overhauls:** set `mods.wto.variables.compatibility.allowMissingVanillaTargets: true` (or `allowAlreadySatisfied: true`) in `.ymb/config.yaml` if another overhaul removes or pre-matches vanilla ammo roles.

Need help? Drop into [YSM Community Discord](https://discord.gg/33Sqn6dTjf) with your YMB version and command output.

| Previous | You are here | Next |
| --- | --- | --- |
| [WTO overview](https://github.com/Yokaiste/WTO) | Customize WTO | [YMB documentation](https://github.com/Yokaiste/YMB/blob/master/docs/README.md) |
