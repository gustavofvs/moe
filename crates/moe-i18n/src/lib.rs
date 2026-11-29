//! UI strings in Fluent (`locales/*.ftl`): English and Brazilian Portuguese.
//! A test keeps both files on the same set of messages.

use fluent_bundle::concurrent::FluentBundle;
use fluent_bundle::{FluentArgs, FluentResource, FluentValue};
use unic_langid::{LanguageIdentifier, langid};

/// Argument value for [`I18n::ta`].
pub use fluent_bundle::FluentValue as Value;

const EN: &str = include_str!("../locales/en.ftl");
const PT_BR: &str = include_str!("../locales/pt-BR.ftl");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En,
    PtBr,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::PtBr => "pt-BR",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s {
            "en" => Some(Lang::En),
            "pt-BR" | "pt" => Some(Lang::PtBr),
            _ => None,
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Lang::En => Lang::PtBr,
            Lang::PtBr => Lang::En,
        }
    }

    /// macOS preferred language, then `LANG`.
    pub fn detect() -> Self {
        let mac = std::process::Command::new("defaults")
            .args(["read", "-g", "AppleLanguages"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .and_then(|s| s.split('"').nth(1).map(str::to_string));
        let tag = mac.or_else(|| std::env::var("LANG").ok()).unwrap_or_default();
        let lang = if tag.to_lowercase().starts_with("pt") { Lang::PtBr } else { Lang::En };
        tracing::debug!(%tag, ?lang, "language detected");
        lang
    }

    fn source(self) -> (&'static str, LanguageIdentifier) {
        match self {
            Lang::En => (EN, langid!("en")),
            Lang::PtBr => (PT_BR, langid!("pt-BR")),
        }
    }
}

pub struct I18n {
    pub lang: Lang,
    bundle: FluentBundle<FluentResource>,
}

impl I18n {
    pub fn new(lang: Lang) -> Self {
        let (src, id) = lang.source();
        let res = FluentResource::try_new(src.to_string()).unwrap_or_else(|(res, errs)| {
            tracing::error!(?errs, lang = lang.code(), "ftl parse errors");
            res
        });
        let mut bundle = FluentBundle::new_concurrent(vec![id]);
        // No Unicode isolation marks around placeables: GPUI would draw them as boxes.
        bundle.set_use_isolating(false);
        if let Err(errs) = bundle.add_resource(res) {
            tracing::error!(?errs, "ftl duplicate messages");
        }
        I18n { lang, bundle }
    }

    /// The message, or its id when missing (logged).
    pub fn t(&self, id: &str) -> String {
        self.fmt(id, None)
    }

    /// The message, or `fallback` when there is none (text that comes from an agent).
    pub fn t_or(&self, id: &str, fallback: &str) -> String {
        if self.bundle.has_message(id) { self.fmt(id, None) } else { fallback.to_string() }
    }

    /// The message with arguments: `i.ta("worked-for", &[("secs", 12.into())])`.
    pub fn ta(&self, id: &str, args: &[(&str, FluentValue)]) -> String {
        let mut a = FluentArgs::new();
        for (k, v) in args {
            a.set(*k, v.clone());
        }
        self.fmt(id, Some(&a))
    }

    fn fmt(&self, id: &str, args: Option<&FluentArgs>) -> String {
        let Some(pattern) = self.bundle.get_message(id).and_then(|m| m.value()) else {
            tracing::warn!(id, lang = self.lang.code(), "missing translation");
            return id.to_string();
        };
        let mut errs = vec![];
        let s = self.bundle.format_pattern(pattern, args, &mut errs);
        if !errs.is_empty() {
            tracing::warn!(id, ?errs, "translation format errors");
        }
        s.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(src: &str) -> Vec<String> {
        let mut v: Vec<String> = src
            .lines()
            .filter(|l| !l.starts_with([' ', '#', '-']) && l.contains(" ="))
            .map(|l| l.split(" =").next().unwrap().trim().to_string())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn both_languages_have_the_same_messages() {
        assert_eq!(ids(EN), ids(PT_BR));
        assert!(ids(EN).len() > 20);
    }

    #[test]
    fn every_message_formats_cleanly() {
        for lang in [Lang::En, Lang::PtBr] {
            let i = I18n::new(lang);
            for id in ids(lang.source().0) {
                let s = i.ta(&id, &[("n", 2.into()), ("secs", 12.into()), ("what", "x".into()), ("done", 1.into()), ("total", 3.into()), ("name", "x".into()), ("step", "x".into())]);
                assert_ne!(s, id, "{id} missing in {lang:?}");
            }
        }
        assert_eq!(I18n::new(Lang::PtBr).ta("worked-for", &[("secs", "12s".into())]), "Trabalhou por 12s");
        let wip = |w: usize| I18n::new(Lang::PtBr).ta("board-wip", &[("n", 3.into()), ("max", 3.into()), ("waiting", w.into())]);
        assert_eq!(wip(0), "3/3 trabalhando");
        assert_eq!(wip(1), "3/3 trabalhando · 1 esperando você");
    }
}
