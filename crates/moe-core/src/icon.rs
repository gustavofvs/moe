//! Project icon discovery (after Orca's repo-icon-autodetect): conventional icon files, the
//! favicon href of the web entrypoint, then the GitHub owner avatar. No network access here.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Icons larger than this are not worth drawing in a sidebar.
const MAX_ICON_BYTES: u64 = 512 * 1024;
/// Avoid reading large entrypoints just to find a favicon href.
const MAX_SOURCE_BYTES: u64 = 256 * 1024;

const STEMS: &[&str] = &[
    "favicon", "public/favicon", "app/favicon", "app/icon", "src/favicon", "src/app/icon",
    "assets/favicon", "assets/icon", "static/favicon", "logo", "public/logo", "public/icon",
    "src-tauri/icons/icon", "app-icon", "icon", "build/icon", "resources/icon", "assets/logo",
    "docs/logo", ".github/logo",
];
/// Formats the GPUI image loader can draw.
const EXTENSIONS: &[&str] = &["png", "webp", "svg", "jpg", "jpeg", "gif", "ico"];
const SOURCE_FILES: &[&str] = &[
    "index.html", "public/index.html", "app/routes/__root.tsx", "src/routes/__root.tsx",
    "app/root.tsx", "src/root.tsx", "src/index.html",
];
const SKIP_DIRS: &[&str] = &["node_modules", "target", "Pods", "build", "dist"];

#[derive(Clone, Debug, PartialEq)]
pub enum ProjectIcon {
    File(PathBuf),
    Remote(String),
}

/// Best icon for the project at `dir`, without network access.
pub fn discover(dir: &Path) -> Option<ProjectIcon> {
    let found = conventional_file(dir)
        .or_else(|| appiconset_png(dir, 0))
        .or_else(|| href_file(dir))
        .map(ProjectIcon::File)
        .or_else(|| github_avatar(dir).map(ProjectIcon::Remote));
    tracing::debug!(dir = %dir.display(), icon = ?found, "project icon discovery");
    found
}

fn is_image(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() || meta.len() > MAX_ICON_BYTES {
        return false;
    }
    let Ok(bytes) = std::fs::read(path) else { return false };
    let head = &bytes[..bytes.len().min(1024)];
    head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(&[0xFF, 0xD8, 0xFF])
        || head.starts_with(b"GIF8")
        || head.starts_with(&[0, 0, 1, 0])
        || (head.len() > 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP")
        || String::from_utf8_lossy(head).contains("<svg")
}

fn conventional_file(dir: &Path) -> Option<PathBuf> {
    STEMS.iter().flat_map(|s| EXTENSIONS.iter().map(move |e| dir.join(format!("{s}.{e}")))).find(|p| is_image(p))
}

/// Xcode asset catalogs: the largest PNG of the first `*.appiconset` (shallow walk).
fn appiconset_png(dir: &Path, depth: u8) -> Option<PathBuf> {
    let mut subdirs = Vec::new();
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !path.is_dir() || name.starts_with('.') || SKIP_DIRS.contains(&name.as_str()) {
            continue;
        }
        if name.ends_with(".appiconset") {
            let best = std::fs::read_dir(&path)
                .ok()?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "png") && is_image(p))
                .max_by_key(|p| std::fs::metadata(p).map_or(0, |m| m.len()));
            if best.is_some() {
                return best;
            }
        } else if depth < 4 {
            subdirs.push(path);
        }
    }
    subdirs.sort();
    subdirs.into_iter().find_map(|d| appiconset_png(&d, depth + 1))
}

fn href_file(dir: &Path) -> Option<PathBuf> {
    for source in SOURCE_FILES {
        let path = dir.join(source);
        if !std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= MAX_SOURCE_BYTES) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Some(href) = icon_href(&text) else { continue };
        for rel in href_candidates(&href, source) {
            let file = dir.join(&rel);
            if is_image(&file) {
                return Some(file);
            }
        }
    }
    None
}

/// Value of `name` in `seg` written as `name="v"` or `name: "v"`.
fn attr(seg: &str, name: &str) -> Option<String> {
    let lower = seg.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        if lower[..at].chars().next_back().is_some_and(|c| c.is_ascii_alphanumeric() || c == '-') {
            continue;
        }
        let rest = seg[from..].trim_start();
        let Some(rest) = rest.strip_prefix(['=', ':']) else { continue };
        let rest = rest.trim_start();
        let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let body = &rest[1..];
        return body.find(quote).map(|end| body[..end].to_string());
    }
    None
}

fn icon_href(source: &str) -> Option<String> {
    let lower = source.to_ascii_lowercase();
    let html = lower.match_indices("<link").filter_map(|(i, _)| {
        let end = source[i..].find('>')? + i;
        Some(&source[i..end])
    });
    // Object form (React Router / Next `links()`): innermost braces only.
    let objects = source.split('{').filter_map(|s| s.split('}').next().filter(|_| s.contains('}')));
    for seg in html.chain(objects) {
        let is_icon = attr(seg, "rel").is_some_and(|r| {
            let r = r.to_ascii_lowercase();
            r == "icon" || r == "shortcut icon"
        });
        if is_icon && let Some(href) = attr(seg, "href") {
            return Some(href.split('?').next().unwrap_or("").to_string());
        }
    }
    None
}

/// Orca's iconHrefCandidates: relative to the source file's directory, `public/`, then the root.
fn href_candidates(href: &str, source_file: &str) -> Vec<String> {
    let href = href.trim();
    if href.is_empty() || href.starts_with("//") || href.split('/').next().is_some_and(|s| s.contains(':')) {
        return Vec::new();
    }
    let root_relative = href.starts_with('/');
    let path = href.split(['?', '#']).next().unwrap_or("").replace('\\', "/");
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    // Repository-controlled hrefs must stay inside the project.
    if parts.is_empty() || parts.contains(&"..") {
        return Vec::new();
    }
    let clean = parts.join("/");
    let mut out = Vec::new();
    if !root_relative && let Some((dirname, _)) = source_file.rsplit_once('/') {
        out.push(format!("{dirname}/{clean}"));
    }
    for c in [format!("public/{clean}"), clean] {
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

fn github_avatar(dir: &Path) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(["remote", "get-url", "origin"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let url = String::from_utf8_lossy(&out.stdout);
    let owner = github_owner(url.trim())?;
    Some(format!("https://github.com/{owner}.png?size=128"))
}

/// Handles https://, ssh:// and scp-style (`git@github.com:o/r`) remotes.
fn github_owner(url: &str) -> Option<&str> {
    let i = url.find("github.com")?;
    if !url[..i].ends_with(['/', '@']) {
        return None;
    }
    let rest = url[i + "github.com".len()..].strip_prefix([':', '/'])?;
    let owner = rest.split('/').next()?;
    (!owner.is_empty() && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).then_some(owner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000";

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("moe-icon-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }
    fn put(dir: &Path, rel: &str, bytes: &[u8]) {
        let p = dir.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }
    fn git_origin(dir: &Path, url: &str) {
        for args in [vec!["init", "-q"], vec!["remote", "add", "origin", url]] {
            assert!(Command::new("git").arg("-C").arg(dir).args(args).status().unwrap().success());
        }
    }

    #[test]
    fn conventional_file_wins_and_checks_signature() {
        let d = tmp("conv");
        put(&d, "favicon.png", b"not an image");
        put(&d, "public/logo.svg", b"<svg xmlns=''/>");
        put(&d, "icon.png", PNG);
        assert_eq!(discover(&d), Some(ProjectIcon::File(d.join("public/logo.svg"))));
    }

    #[test]
    fn oversized_icon_is_skipped() {
        let d = tmp("big");
        let mut big = PNG.to_vec();
        big.resize(MAX_ICON_BYTES as usize + 1, 0);
        put(&d, "favicon.png", &big);
        assert_eq!(discover(&d), None);
    }

    #[test]
    fn appiconset_picks_largest_png() {
        let d = tmp("xcode");
        put(&d, "App/Assets.xcassets/AppIcon.appiconset/small.png", PNG);
        put(&d, "App/Assets.xcassets/AppIcon.appiconset/big.png", b"\x89PNG\r\n\x1a\n0000000000000000");
        assert_eq!(discover(&d), Some(ProjectIcon::File(d.join("App/Assets.xcassets/AppIcon.appiconset/big.png"))));
    }

    #[test]
    fn html_href_resolves_under_public() {
        let d = tmp("href");
        put(&d, "index.html", br#"<head><link rel="icon" type="image/png" href="/brand/mark.png?v=2"></head>"#);
        put(&d, "public/brand/mark.png", PNG);
        assert_eq!(discover(&d), Some(ProjectIcon::File(d.join("public/brand/mark.png"))));
    }

    #[test]
    fn root_tsx_object_href() {
        let d = tmp("root");
        put(&d, "app/root.tsx", br"export const links = () => [{ rel: 'icon', href: 'fav.png' }];");
        put(&d, "app/fav.png", PNG);
        assert_eq!(discover(&d), Some(ProjectIcon::File(d.join("app/fav.png"))));
    }

    #[test]
    fn hrefs_cannot_escape_or_go_remote() {
        assert_eq!(href_candidates("../secret.png", "index.html"), [] as [std::string::String; 0]);
        assert_eq!(href_candidates("https://x.dev/a.png", "index.html"), [] as [std::string::String; 0]);
        assert_eq!(href_candidates("//x.dev/a.png", "index.html"), [] as [std::string::String; 0]);
        assert_eq!(href_candidates("a.png", "src/index.html"), ["src/a.png", "public/a.png", "a.png"]);
    }

    #[test]
    fn github_avatar_is_last_resort() {
        let d = tmp("gh");
        git_origin(&d, "git@github.com:moizes/moe.git");
        assert_eq!(discover(&d), Some(ProjectIcon::Remote("https://github.com/moizes.png?size=128".into())));
        put(&d, "logo.png", PNG);
        assert_eq!(discover(&d), Some(ProjectIcon::File(d.join("logo.png"))));
    }

    #[test]
    fn owner_parsing() {
        assert_eq!(github_owner("https://github.com/a-b/c.git"), Some("a-b"));
        assert_eq!(github_owner("ssh://git@github.com/a/c"), Some("a"));
        assert_eq!(github_owner("https://evilgithub.com/a/c"), None);
        assert_eq!(github_owner("https://gitlab.com/a/c"), None);
    }
}
