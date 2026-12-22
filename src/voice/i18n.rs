/// Languages of the interface: one file each in `locales/`.
pub fn available() -> Vec<String> {
    let mut l: Vec<String> = rust_i18n::available_locales!()
        .iter()
        .map(|l| l.to_string())
        .collect();
    l.sort();
    l
}

pub fn system() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .find(|v| !v.is_empty())
        .and_then(|v| v.split(['_', '.', '@']).next().map(str::to_string))
        .filter(|l| available().contains(l))
        .unwrap_or_else(|| "en".into())
}

/// `choice` is a language code, or "auto" for the system's.
pub fn apply(choice: &str) {
    let locale = if available().iter().any(|l| l == choice) {
        choice.to_string()
    } else {
        system()
    };
    rust_i18n::set_locale(&locale);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    fn keys(prefix: &str, v: &serde_yaml_ng::Value, out: &mut BTreeSet<String>) {
        match v.as_mapping() {
            Some(m) => {
                for (k, v) in m {
                    keys(&format!("{prefix}.{}", k.as_str().unwrap()), v, out);
                }
            }
            None => {
                let vars = v
                    .as_str()
                    .map(|s| s.matches("%{").count())
                    .unwrap_or_default();
                out.insert(format!("{prefix} ({vars} variables)"));
            }
        }
    }

    #[test]
    fn every_language_has_every_string() {
        let load = |l: &str| {
            let path = format!("{}/locales/{l}.yml", env!("CARGO_MANIFEST_DIR"));
            let v = serde_yaml_ng::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            let mut out = BTreeSet::new();
            keys("", &v, &mut out);
            out
        };
        let english = load("en");
        assert!(super::available().len() >= 4);
        for l in super::available() {
            let missing: Vec<_> = english.symmetric_difference(&load(&l)).cloned().collect();
            assert!(missing.is_empty(), "{l}: {missing:?}");
        }
    }
}
