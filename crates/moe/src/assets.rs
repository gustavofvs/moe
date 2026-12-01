//! Phosphor Icons Regular 2.1.1 (MIT) and Moe’s other bundled images.

use std::borrow::Cow;

use gpui::{AssetSource, SharedString};

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let own: Option<&'static [u8]> = match path {
            "phosphor/arrow-clockwise.svg" => Some(include_bytes!("../../../assets/icons/phosphor/arrow-clockwise.svg")),
            "phosphor/arrow-down.svg" => Some(include_bytes!("../../../assets/icons/phosphor/arrow-down.svg")),
            "phosphor/arrows-out.svg" => Some(include_bytes!("../../../assets/icons/phosphor/arrows-out.svg")),
            "phosphor/arrow-up.svg" => Some(include_bytes!("../../../assets/icons/phosphor/arrow-up.svg")),
            "phosphor/bookmark-simple.svg" => Some(include_bytes!("../../../assets/icons/phosphor/bookmark-simple.svg")),
            "phosphor/caret-down.svg" => Some(include_bytes!("../../../assets/icons/phosphor/caret-down.svg")),
            "phosphor/caret-left.svg" => Some(include_bytes!("../../../assets/icons/phosphor/caret-left.svg")),
            "phosphor/caret-right.svg" => Some(include_bytes!("../../../assets/icons/phosphor/caret-right.svg")),
            "phosphor/caret-up.svg" => Some(include_bytes!("../../../assets/icons/phosphor/caret-up.svg")),
            "phosphor/chat-circle.svg" => Some(include_bytes!("../../../assets/icons/phosphor/chat-circle.svg")),
            "phosphor/check.svg" => Some(include_bytes!("../../../assets/icons/phosphor/check.svg")),
            "phosphor/check-circle.svg" => Some(include_bytes!("../../../assets/icons/phosphor/check-circle.svg")),
            "phosphor/clock.svg" => Some(include_bytes!("../../../assets/icons/phosphor/clock.svg")),
            "phosphor/columns.svg" => Some(include_bytes!("../../../assets/icons/phosphor/columns.svg")),
            "phosphor/copy-simple.svg" => Some(include_bytes!("../../../assets/icons/phosphor/copy-simple.svg")),
            "phosphor/database.svg" => Some(include_bytes!("../../../assets/icons/phosphor/database.svg")),
            "phosphor/dots-three.svg" => Some(include_bytes!("../../../assets/icons/phosphor/dots-three.svg")),
            "phosphor/file-text.svg" => Some(include_bytes!("../../../assets/icons/phosphor/file-text.svg")),
            "phosphor/folder-simple.svg" => Some(include_bytes!("../../../assets/icons/phosphor/folder-simple.svg")),
            "phosphor/gear-six.svg" => Some(include_bytes!("../../../assets/icons/phosphor/gear-six.svg")),
            "phosphor/git-branch.svg" => Some(include_bytes!("../../../assets/icons/phosphor/git-branch.svg")),
            "phosphor/git-fork.svg" => Some(include_bytes!("../../../assets/icons/phosphor/git-fork.svg")),
            "phosphor/git-merge.svg" => Some(include_bytes!("../../../assets/icons/phosphor/git-merge.svg")),
            "phosphor/github-logo.svg" => Some(include_bytes!("../../../assets/icons/phosphor/github-logo.svg")),
            "phosphor/gitlab-logo.svg" => Some(include_bytes!("../../../assets/icons/phosphor/gitlab-logo.svg")),
            "phosphor/globe-simple.svg" => Some(include_bytes!("../../../assets/icons/phosphor/globe-simple.svg")),
            "phosphor/house.svg" => Some(include_bytes!("../../../assets/icons/phosphor/house.svg")),
            "phosphor/laptop.svg" => Some(include_bytes!("../../../assets/icons/phosphor/laptop.svg")),
            "phosphor/lightning.svg" => Some(include_bytes!("../../../assets/icons/phosphor/lightning.svg")),
            "phosphor/list-checks.svg" => Some(include_bytes!("../../../assets/icons/phosphor/list-checks.svg")),
            "phosphor/paper-plane-tilt.svg" => Some(include_bytes!("../../../assets/icons/phosphor/paper-plane-tilt.svg")),
            "phosphor/pencil-simple.svg" => Some(include_bytes!("../../../assets/icons/phosphor/pencil-simple.svg")),
            "phosphor/plus.svg" => Some(include_bytes!("../../../assets/icons/phosphor/plus.svg")),
            "phosphor/shield.svg" => Some(include_bytes!("../../../assets/icons/phosphor/shield.svg")),
            "phosphor/sidebar-simple.svg" => Some(include_bytes!("../../../assets/icons/phosphor/sidebar-simple.svg")),
            "phosphor/stop.svg" => Some(include_bytes!("../../../assets/icons/phosphor/stop.svg")),
            "phosphor/terminal-window.svg" => Some(include_bytes!("../../../assets/icons/phosphor/terminal-window.svg")),
            "phosphor/tree-structure.svg" => Some(include_bytes!("../../../assets/icons/phosphor/tree-structure.svg")),
            "phosphor/warning-circle.svg" => Some(include_bytes!("../../../assets/icons/phosphor/warning-circle.svg")),
            "phosphor/wrench.svg" => Some(include_bytes!("../../../assets/icons/phosphor/wrench.svg")),
            "phosphor/x.svg" => Some(include_bytes!("../../../assets/icons/phosphor/x.svg")),
            "agents/claude.svg" => Some(include_bytes!("../../../assets/agents/claude.svg")),
            "agents/codex.svg" => Some(include_bytes!("../../../assets/agents/codex.svg")),
            "agents/agy.svg" => Some(include_bytes!("../../../assets/agents/agy.svg")),
            "isp/blade-0.svg" => Some(include_bytes!("../../../assets/ispinner/blade-0.svg")),
            "isp/blade-1.svg" => Some(include_bytes!("../../../assets/ispinner/blade-1.svg")),
            "isp/blade-2.svg" => Some(include_bytes!("../../../assets/ispinner/blade-2.svg")),
            "isp/blade-3.svg" => Some(include_bytes!("../../../assets/ispinner/blade-3.svg")),
            "isp/blade-4.svg" => Some(include_bytes!("../../../assets/ispinner/blade-4.svg")),
            "isp/blade-5.svg" => Some(include_bytes!("../../../assets/ispinner/blade-5.svg")),
            "isp/blade-6.svg" => Some(include_bytes!("../../../assets/ispinner/blade-6.svg")),
            "isp/blade-7.svg" => Some(include_bytes!("../../../assets/ispinner/blade-7.svg")),
            "moe/mark.png" => Some(include_bytes!("../../../assets/moe-mark.png")),
            _ => None,
        };
        if let Some(bytes) = own { Ok(Some(Cow::Borrowed(bytes))) } else {
            if path.starts_with("phosphor/") {
                tracing::warn!(path, "missing Phosphor icon");
            }
            gpui_kit_assets::AllAssets.load(path)
        }
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        gpui_kit_assets::AllAssets.list(path)
    }
}

/// Phosphor icon path for `Icon::empty().path(..)` / `svg().path(..)`.
#[macro_export]
macro_rules! ph {
    ($name:literal) => {
        concat!("phosphor/", $name, ".svg")
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_replacement_icons_exist() {
        for path in [ph!("check"), ph!("arrows-out"), ph!("arrow-down"), ph!("arrow-clockwise")] {
            let loaded = Assets.load(path).expect("asset lookup");
            assert!(loaded.is_some(), "missing bundled icon asset: {path}");
        }
    }
}
