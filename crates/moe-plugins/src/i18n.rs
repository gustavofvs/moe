//! Fluent (`.ftl`) localization for plugins: loads `locales/*.ftl` files from disk and/or
//! inline `.ftl` sources registered through `i18n.add-ftl`, and formats messages in Moe's
//! active UI language with fallback to base language and English.

use std::collections::BTreeMap;
use std::path::Path;

use fluent_bundle::concurrent::FluentBundle;
use fluent_bundle::{FluentArgs, FluentResource, FluentValue};
use unic_langid::LanguageIdentifier;

use crate::bindings::moe::plugin::i18n as wit_i18n;

/// Per-plugin collection of Fluent bundles, keyed by lowercased BCP-47 locale tag.
#[derive(Default)]
pub struct PluginI18n {
    bundles: BTreeMap<String, FluentBundle<FluentResource>>,
}

impl PluginI18n {
    /// Parses and adds Fluent `.ftl` source for `lang` (e.g. `"en"`, `"pt-BR"`).
    /// Duplicate message ids in later calls override earlier ones.
    pub fn add_ftl(&mut self, lang: &str, source: &str) -> Result<(), String> {
        let trimmed = lang.trim();
        let lang_id: LanguageIdentifier = trimmed.parse().map_err(|e| format!("invalid locale \"{trimmed}\": {e}"))?;
        let key = trimmed.to_ascii_lowercase();
        let res = match FluentResource::try_new(source.to_string()) {
            Ok(r) => r,
            Err((r, errs)) => {
                let first = errs.first().map_or_else(|| "parse error".to_string(), ToString::to_string);
                if r.entries().next().is_none() {
                    return Err(format!("ftl ({trimmed}): {first}"));
                }
                tracing::warn!(lang = trimmed, count = errs.len(), first = %first, "plugin ftl parse errors (using valid entries)");
                r
            }
        };
        let bundle = self.bundles.entry(key).or_insert_with(|| {
            let mut b = FluentBundle::new_concurrent(vec![lang_id]);
            // Avoid Unicode bidi isolation characters around placeables (GPUI draws them as boxes).
            b.set_use_isolating(false);
            b
        });
        bundle.add_resource_overriding(res);
        Ok(())
    }

    /// Loads every `<lang>.ftl` file inside `dir`, if it exists.
    pub fn load_dir(&mut self, plugin: &str, dir: &Path) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut files: Vec<_> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "ftl") && p.is_file())
            .collect();
        files.sort();
        for file in files {
            let Some(stem) = file.file_stem().and_then(|s| s.to_str()) else { continue };
            match std::fs::read_to_string(&file) {
                Ok(src) => {
                    if let Err(e) = self.add_ftl(stem, &src) {
                        tracing::warn!(plugin, file = %file.display(), error = %e, "plugin ftl skipped");
                    } else {
                        tracing::debug!(plugin, lang = stem, file = %file.display(), "plugin ftl loaded");
                    }
                }
                Err(e) => tracing::warn!(plugin, file = %file.display(), error = %e, "plugin ftl unreadable"),
            }
        }
    }

    /// Ordered fallback chain for `lang`: exact match → base language → regional match → `"en"` → any.
    fn chain(&self, lang: &str) -> Vec<&str> {
        let mut keys: Vec<&str> = vec![];
        let want = lang.trim().to_ascii_lowercase();
        let base = want.split(['-', '_']).next().unwrap_or(&want);

        if let Some((actual, _)) = self.bundles.get_key_value(&want) {
            keys.push(actual.as_str());
        }
        if let Some((actual, _)) = self.bundles.get_key_value(base)
            && !keys.contains(&actual.as_str())
        {
            keys.push(actual.as_str());
        }
        // If UI lang is "pt" and plugin provides "pt-br", match it.
        for k in self.bundles.keys() {
            if k.split(['-', '_']).next() == Some(base) && !keys.contains(&k.as_str()) {
                keys.push(k.as_str());
            }
        }
        if let Some((actual, _)) = self.bundles.get_key_value("en")
            && !keys.contains(&actual.as_str())
        {
            keys.push(actual.as_str());
        }
        for k in self.bundles.keys() {
            if !keys.contains(&k.as_str()) {
                keys.push(k.as_str());
            }
        }
        keys
    }

    pub fn has(&self, lang: &str, id: &str) -> bool {
        let (msg_id, attr_id) = match id.split_once('.') {
            Some((m, a)) if !m.is_empty() && !a.is_empty() => (m, Some(a)),
            _ => (id, None),
        };
        for key in self.chain(lang) {
            if let Some(msg) = self.bundles[key].get_message(msg_id) {
                let found = match attr_id {
                    Some(a) => msg.get_attribute(a).is_some(),
                    None => msg.value().is_some(),
                };
                if found {
                    return true;
                }
            }
        }
        false
    }

    pub fn format(&self, lang: &str, id: &str, args: &[wit_i18n::Arg]) -> String {
        let (msg_id, attr_id) = match id.split_once('.') {
            Some((m, a)) if !m.is_empty() && !a.is_empty() => (m, Some(a)),
            _ => (id, None),
        };
        for key in self.chain(lang) {
            let bundle = &self.bundles[key];
            if let Some(msg) = bundle.get_message(msg_id) {
                let pattern = match attr_id {
                    Some(a) => msg.get_attribute(a).map(|at| at.value()),
                    None => msg.value(),
                };
                if let Some(pattern) = pattern {
                    let fluent_args = if args.is_empty() {
                        None
                    } else {
                        let mut a = FluentArgs::new();
                        for arg in args {
                            let v = match &arg.value {
                                wit_i18n::ArgValue::Str(s) => FluentValue::from(s.as_str()),
                                wit_i18n::ArgValue::Num(n) => FluentValue::from(*n),
                            };
                            a.set(arg.name.as_str(), v);
                        }
                        Some(a)
                    };
                    let mut errs = vec![];
                    let out = bundle.format_pattern(pattern, fluent_args.as_ref(), &mut errs);
                    if !errs.is_empty() {
                        tracing::warn!(id, lang, ?errs, "plugin ftl format errors");
                    }
                    return out.into_owned();
                }
            }
        }
        id.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s_arg(name: &str, v: &str) -> wit_i18n::Arg {
        wit_i18n::Arg { name: name.into(), value: wit_i18n::ArgValue::Str(v.into()) }
    }

    fn n_arg(name: &str, v: f64) -> wit_i18n::Arg {
        wit_i18n::Arg { name: name.into(), value: wit_i18n::ArgValue::Num(v) }
    }

    #[test]
    fn formats_messages_plurals_attributes_and_fallbacks() {
        let mut i = PluginI18n::default();
        i.add_ftl(
            "en",
            r#"
hello = Hello, { $name }!
alerts = { $n ->
    [one] { $n } alert
   *[other] { $n } alerts
}
only-en = Fallback works
btn = Deploy
    .tooltip = Deliver { $tag }
"#,
        )
        .unwrap();
        i.add_ftl(
            "pt-BR",
            r#"
hello = Olá, { $name }!
alerts = { $n ->
    [one] { $n } alerta
   *[other] { $n } alertas
}
"#,
        )
        .unwrap();

        assert_eq!(i.format("pt-BR", "hello", &[s_arg("name", "Deploy")]), "Olá, Deploy!");
        assert_eq!(i.format("pt", "hello", &[s_arg("name", "Deploy")]), "Olá, Deploy!");
        assert_eq!(i.format("en", "hello", &[s_arg("name", "Deploy")]), "Hello, Deploy!");
        assert_eq!(i.format("pt-BR", "alerts", &[n_arg("n", 1.0)]), "1 alerta");
        assert_eq!(i.format("pt-BR", "alerts", &[n_arg("n", 3.0)]), "3 alertas");
        assert_eq!(i.format("en", "alerts", &[n_arg("n", 1.0)]), "1 alert");
        assert_eq!(i.format("pt-BR", "only-en", &[]), "Fallback works");
        assert_eq!(i.format("en", "btn.tooltip", &[s_arg("tag", "v1")]), "Deliver v1");
        assert!(i.has("pt-BR", "only-en"));
        assert!(!i.has("pt-BR", "missing-key"));
        assert_eq!(i.format("pt-BR", "missing-key", &[]), "missing-key");
    }

    #[test]
    fn loads_ftl_files_from_locales_directory() {
        let dir = std::env::temp_dir().join(format!("moe-plugin-ftl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("en.ftl"), "title = Deployments\n").unwrap();
        std::fs::write(dir.join("pt-BR.ftl"), "title = Implantações\n").unwrap();

        let mut i = PluginI18n::default();
        i.load_dir("test", &dir);
        assert_eq!(i.format("pt-BR", "title", &[]), "Implantações");
        assert_eq!(i.format("en", "title", &[]), "Deployments");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
