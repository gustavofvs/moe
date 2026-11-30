//! The app version, YYYY.MM.PATCH.MINOR (ADR 0016). The full string lives in the VERSION file at
//! the repo root; Cargo only takes three parts, so Cargo.toml holds YYYY.MM.PATCH.

/// "2026.11.0.0": YYYY.MM, the release within that month, a small fix on top of it.
pub fn full() -> &'static str {
    include_str!("../../../VERSION").trim()
}

/// "2026.11.0": what Cargo and `CFBundleShortVersionString` carry.
pub fn short() -> &'static str {
    let f = full();
    f.rsplit_once('.').map_or(f, |(head, _)| head)
}

/// Splits "a.b.c[.d]" into numbers; `None` if any part is not a plain number.
pub fn parse(s: &str) -> Option<Vec<u64>> {
    s.trim().split('.').map(|p| if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) { None } else { p.parse().ok() }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_numeric_parts_only() {
        assert_eq!(parse("2026.11.0.0"), Some(vec![2026, 11, 0, 0]));
        assert_eq!(parse(" 0.1.0\n"), Some(vec![0, 1, 0]));
        assert_eq!(parse("1..2"), None);
        assert_eq!(parse("1.x"), None);
        assert_eq!(parse("1.-2"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn version_file_agrees_with_cargo() {
        let parts = parse(full()).expect("VERSION is YYYY.MM.PATCH.MINOR");
        assert_eq!(parts.len(), 4, "VERSION has four parts");
        assert_eq!(short(), env!("CARGO_PKG_VERSION"), "VERSION's first three parts are Cargo's version");
        assert!((1..=12).contains(&parts[1]), "MM is a month");
    }

    #[cfg(unix)]
    #[test]
    fn release_script_bump_logic() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let out = std::process::Command::new("bash").arg(root.join("scripts/release.test.sh")).output().expect("bash runs");
        assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
}
