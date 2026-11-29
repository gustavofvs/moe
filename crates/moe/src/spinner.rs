//! The iOS activity indicator, after iSpinner (MIT, assets/ispinner): 8 blades, 1 s
//! linear, each blade fading 0.85 → 0.25 with a 125 ms phase offset.

use std::time::Duration;

use gpui::{Animation, AnimationExt as _, ElementId, Hsla, IntoElement, ParentElement as _, Styled as _, div, px, svg};

const BLADES: [&str; 8] = [
    "isp/blade-0.svg", "isp/blade-1.svg", "isp/blade-2.svg", "isp/blade-3.svg",
    "isp/blade-4.svg", "isp/blade-5.svg", "isp/blade-6.svg", "isp/blade-7.svg",
];

/// iSpinner's keyframes: 0% → 0.85, 50% → 0.25, 100% → 0.25.
fn blade_opacity(t: f32) -> f32 {
    if t < 0.5 { 0.85 - (0.85 - 0.25) * (t / 0.5) } else { 0.25 }
}

/// `size` 20 is iSpinner's default, 35 its large variant; any size scales.
pub fn ispinner(id: impl Into<ElementId>, size: f32, color: Hsla) -> impl IntoElement {
    let id: ElementId = id.into();
    div().relative().size(px(size)).flex_none().children(BLADES.iter().enumerate().map(move |(i, path)| {
        // CSS delay for blade i is -1.625 s + i·0.125 s: the blade starts that far into its cycle.
        let phase = (1.625 - i as f32 * 0.125).rem_euclid(1.);
        svg()
            .path(*path)
            .absolute()
            .top_0()
            .left_0()
            .size(px(size))
            .text_color(color)
            .with_animation(ElementId::NamedChild(std::sync::Arc::new(id.clone()), format!("blade-{i}").into()), Animation::new(Duration::from_secs(1)).repeat(), move |el, v| {
                el.opacity(blade_opacity((v + phase).rem_euclid(1.)))
            })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyframes_match_ispinner() {
        assert!((blade_opacity(0.) - 0.85).abs() < 1e-6);
        assert!((blade_opacity(0.25) - 0.55).abs() < 1e-6);
        assert!((blade_opacity(0.75) - 0.25).abs() < 1e-6);
    }
}
