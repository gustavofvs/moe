//! Bundled Boxicons (MIT, assets/icons/LICENSE-BOXICONS.txt) under `bx/`, then gpui-kit's set.

use std::borrow::Cow;

use gpui::{AssetSource, SharedString};

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let own: Option<&'static [u8]> = match path {
        "bx/bx-bolt-circle.svg" => Some(include_bytes!("../../../assets/icons/bx-bolt-circle.svg")),
        "bx/bx-bookmark.svg" => Some(include_bytes!("../../../assets/icons/bx-bookmark.svg")),
        "bx/bx-brain.svg" => Some(include_bytes!("../../../assets/icons/bx-brain.svg")),
        "bx/bx-chat.svg" => Some(include_bytes!("../../../assets/icons/bx-chat.svg")),
        "bx/bx-check-circle.svg" => Some(include_bytes!("../../../assets/icons/bx-check-circle.svg")),
        "bx/bx-check-double.svg" => Some(include_bytes!("../../../assets/icons/bx-check-double.svg")),
        "bx/bx-check.svg" => Some(include_bytes!("../../../assets/icons/bx-check.svg")),
        "bx/bx-chevron-down.svg" => Some(include_bytes!("../../../assets/icons/bx-chevron-down.svg")),
        "bx/bx-chevron-left.svg" => Some(include_bytes!("../../../assets/icons/bx-chevron-left.svg")),
        "bx/bx-chevron-right.svg" => Some(include_bytes!("../../../assets/icons/bx-chevron-right.svg")),
        "bx/bx-cog.svg" => Some(include_bytes!("../../../assets/icons/bx-cog.svg")),
        "bx/bx-collapse.svg" => Some(include_bytes!("../../../assets/icons/bx-collapse.svg")),
        "bx/bx-columns.svg" => Some(include_bytes!("../../../assets/icons/bx-columns.svg")),
        "bx/bx-copy.svg" => Some(include_bytes!("../../../assets/icons/bx-copy.svg")),
        "bx/bx-data.svg" => Some(include_bytes!("../../../assets/icons/bx-data.svg")),
        "bx/bx-dollar.svg" => Some(include_bytes!("../../../assets/icons/bx-dollar.svg")),
        "bx/bx-dots-horizontal-rounded.svg" => Some(include_bytes!("../../../assets/icons/bx-dots-horizontal-rounded.svg")),
        "bx/bx-down-arrow-alt.svg" => Some(include_bytes!("../../../assets/icons/bx-down-arrow-alt.svg")),
        "bx/bx-edit.svg" => Some(include_bytes!("../../../assets/icons/bx-edit.svg")),
        "bx/bx-error-circle.svg" => Some(include_bytes!("../../../assets/icons/bx-error-circle.svg")),
        "bx/bx-error.svg" => Some(include_bytes!("../../../assets/icons/bx-error.svg")),
        "bx/bx-expand.svg" => Some(include_bytes!("../../../assets/icons/bx-expand.svg")),
        "bx/bx-file.svg" => Some(include_bytes!("../../../assets/icons/bx-file.svg")),
        "bx/bx-folder.svg" => Some(include_bytes!("../../../assets/icons/bx-folder.svg")),
        "bx/bx-git-branch.svg" => Some(include_bytes!("../../../assets/icons/bx-git-branch.svg")),
        "bx/bx-git-merge.svg" => Some(include_bytes!("../../../assets/icons/bx-git-merge.svg")),
        "bx/bx-git-repo-forked.svg" => Some(include_bytes!("../../../assets/icons/bx-git-repo-forked.svg")),
        "bx/bx-globe.svg" => Some(include_bytes!("../../../assets/icons/bx-globe.svg")),
        "bx/bx-home-alt.svg" => Some(include_bytes!("../../../assets/icons/bx-home-alt.svg")),
        "bx/bx-image-add.svg" => Some(include_bytes!("../../../assets/icons/bx-image-add.svg")),
        "bx/bx-info-circle.svg" => Some(include_bytes!("../../../assets/icons/bx-info-circle.svg")),
        "bx/bx-laptop.svg" => Some(include_bytes!("../../../assets/icons/bx-laptop.svg")),
        "bx/bx-list-check.svg" => Some(include_bytes!("../../../assets/icons/bx-list-check.svg")),
        "bx/bx-loader-alt.svg" => Some(include_bytes!("../../../assets/icons/bx-loader-alt.svg")),
        "bx/bx-minus.svg" => Some(include_bytes!("../../../assets/icons/bx-minus.svg")),
        "bx/bx-paperclip.svg" => Some(include_bytes!("../../../assets/icons/bx-paperclip.svg")),
        "bx/bx-play.svg" => Some(include_bytes!("../../../assets/icons/bx-play.svg")),
        "bx/bx-plug.svg" => Some(include_bytes!("../../../assets/icons/bx-plug.svg")),
        "bx/bx-plus.svg" => Some(include_bytes!("../../../assets/icons/bx-plus.svg")),
        "bx/bx-pulse.svg" => Some(include_bytes!("../../../assets/icons/bx-pulse.svg")),
        "bx/bx-revision.svg" => Some(include_bytes!("../../../assets/icons/bx-revision.svg")),
        "bx/bx-right-arrow-alt.svg" => Some(include_bytes!("../../../assets/icons/bx-right-arrow-alt.svg")),
        "bx/bx-search-alt.svg" => Some(include_bytes!("../../../assets/icons/bx-search-alt.svg")),
        "bx/bx-search.svg" => Some(include_bytes!("../../../assets/icons/bx-search.svg")),
        "bx/bx-send.svg" => Some(include_bytes!("../../../assets/icons/bx-send.svg")),
        "bx/bx-shield-quarter.svg" => Some(include_bytes!("../../../assets/icons/bx-shield-quarter.svg")),
        "bx/bx-sidebar.svg" => Some(include_bytes!("../../../assets/icons/bx-sidebar.svg")),
        "bx/bx-sitemap.svg" => Some(include_bytes!("../../../assets/icons/bx-sitemap.svg")),
        "bx/bx-skip-next.svg" => Some(include_bytes!("../../../assets/icons/bx-skip-next.svg")),
        "bx/bx-stop.svg" => Some(include_bytes!("../../../assets/icons/bx-stop.svg")),
        "bx/bx-target-lock.svg" => Some(include_bytes!("../../../assets/icons/bx-target-lock.svg")),
        "bx/bx-terminal.svg" => Some(include_bytes!("../../../assets/icons/bx-terminal.svg")),
        "bx/bx-time.svg" => Some(include_bytes!("../../../assets/icons/bx-time.svg")),
        "bx/bx-trash.svg" => Some(include_bytes!("../../../assets/icons/bx-trash.svg")),
        "bx/bx-undo.svg" => Some(include_bytes!("../../../assets/icons/bx-undo.svg")),
        "bx/bx-up-arrow-alt.svg" => Some(include_bytes!("../../../assets/icons/bx-up-arrow-alt.svg")),
        "bx/bx-wrench.svg" => Some(include_bytes!("../../../assets/icons/bx-wrench.svg")),
        "bx/bx-x-circle.svg" => Some(include_bytes!("../../../assets/icons/bx-x-circle.svg")),
        "bx/bx-x.svg" => Some(include_bytes!("../../../assets/icons/bx-x.svg")),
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
        match own {
            Some(bytes) => Ok(Some(Cow::Borrowed(bytes))),
            None => {
                if path.starts_with("bx/") {
                    tracing::warn!(path, "missing boxicon");
                }
                gpui_kit_assets::AllAssets.load(path)
            }
        }
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        gpui_kit_assets::AllAssets.list(path)
    }
}

/// Boxicon path for `Icon::empty().path(..)` / `svg().path(..)`.
#[macro_export]
macro_rules! bx {
    ($name:literal) => {
        concat!("bx/bx-", $name, ".svg")
    };
}
