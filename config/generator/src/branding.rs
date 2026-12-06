use serde_json::Value;
use std::collections::{HashMap, HashSet};
use ymb_sdk::localisation::{replace_row, row};
use ymb_sdk::{Context, GeneratedFile, Result, ensure, values};

fn apply(content: &str, replacements: &HashMap<String, String>) -> Result<Option<String>> {
    let mut seen = HashSet::new();
    let mut output = String::with_capacity(content.len());
    for line in content.split_inclusive('\n') {
        if let Some((token, _)) = row(line)
            && let Some(text) = replacements.get(&token)
        {
            ensure(
                seen.insert(token.clone()),
                format!("Duplicate branding token '{token}' in YSM dictionary."),
                "Keep each localisation token unique in INTERFACE_OUTGAME.csv.",
            )?;
            output.push_str(&replace_row(line, &token, text));
        } else {
            output.push_str(line);
        }
    }
    if seen.is_empty() {
        return Ok(None);
    }
    // Welcome-screen tokens (title + subtitle) must appear together if either is present;
    // when YSM's welcome-screen patch is disabled, only the base mod tag may exist.
    let welcome_keys: Vec<_> = replacements
        .keys()
        .filter(|k| k.ends_with("TIT") || k.ends_with("MT"))
        .collect();
    let matched_welcome = welcome_keys.iter().filter(|k| seen.contains(**k)).count();
    ensure(
        matched_welcome == 0 || matched_welcome == welcome_keys.len(),
        "The YSM dictionary has incomplete welcome-screen branding rows.",
        "Update YSM and WTO together, then check the configured branding tokens.",
    )?;
    if output == content {
        return Ok(None);
    }
    Ok(Some(output))
}

pub fn generate(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    let value: Value = ctx.value("branding")?;
    let replacements: HashMap<_, _> = values::record(&value, "branding")?
        .iter()
        .map(|(token, value)| Ok((token.clone(), values::string(value, token)?.to_owned())))
        .collect::<Result<_>>()?;
    let root: String = ctx.value("modRootName")?;
    let path = format!("GameData/Localisation/{root}/INTERFACE_OUTGAME.csv");
    let source = match ctx.read_target(&path) {
        Ok(source) => source,
        Err(error) if error.code.as_deref() == Some("E8") => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    match apply(&source, &replacements)? {
        Some(text) => Ok(vec![ctx.output_text(&path, text)?]),
        None => Ok(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branding_handles_quoting_newlines_disabled_welcome_and_duplicates() {
        let replacements = HashMap::from([
            ("YSM".into(), "WTO".into()),
            ("YSMTIT".into(), "WTO".into()),
            ("YSMMT".into(), "Line 1\r\n\"Line 2\"".into()),
        ]);
        let source = "\"TOKEN\";\"REFTEXT\"\r\n\"YSM\";\"Old\"\r\n\"YSMTIT\";\"Old\"\r\n\"YSMMT\";\"Old\"\r\n\"OTHER\";\"Keep\"\r\n";
        let changed = apply(source, &replacements).unwrap().unwrap();
        assert!(changed.contains("\"YSMMT\";\"Line 1\\n\"\"Line 2\"\"\"\r\n"));
        assert!(changed.contains("\"OTHER\";\"Keep\"\r\n"));
        // Unchanged output skips rewriting the CSV.
        assert!(apply(&changed, &replacements).unwrap().is_none());
        // Disabled welcome-screen (only YSM tag present) succeeds cleanly.
        let tag_only = "\u{feff}\"YSM\";\"Old\"\n\"OTHER\";\"Keep\"\n";
        assert_eq!(
            apply(tag_only, &replacements).unwrap().as_deref(),
            Some("\u{feff}\"YSM\";\"WTO\"\n\"OTHER\";\"Keep\"\n")
        );
        // Unrelated dictionary produces no write.
        assert!(
            apply("\"OTHER\";\"Keep\"\n", &replacements)
                .unwrap()
                .is_none()
        );
        // Half-present welcome tokens fail even when the remaining token already matches.
        assert!(apply(&source.replace("\"YSMMT\"", "\"MISSING\""), &replacements).is_err());
        assert!(apply("\"YSM\";\"WTO\"\r\n\"YSMTIT\";\"WTO\"\r\n", &replacements).is_err());
        // Duplicate token fails.
        assert!(apply(&format!("{source}\"YSM\";\"Dup\"\r\n"), &replacements).is_err());
    }
}
