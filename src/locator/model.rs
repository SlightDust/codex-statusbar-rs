use crate::host::PixelRect;

pub const MODEL_RESERVED_DIP: f64 = 20.0;
pub const COMPOSER_RIGHT_RESERVE_DIP: f64 = 261.3;
pub const COMPOSER_BOTTOM_RESERVE_DIP: f64 = 22.0;
pub const WINDOW_RIGHT_RESERVE_DIP: f64 = 432.0;
pub const WINDOW_BOTTOM_RESERVE_DIP: f64 = 41.3;
pub const COMPOSER_LEFT_RESERVE_DIP: f64 = 160.0;
pub const MINIMUM_DOCK_GAP_DIP: f64 = 4.0;
pub const MINIMUM_VISIBLE_DIP: f64 = 12.0;
pub const MAX_DEPTH: u32 = 30;
pub const MAX_VISITED: u32 = 4000;
pub const MAX_COMPOSER_CHILDREN: u32 = 64;
pub const FULL_WALK_INTERVAL_MS: u64 = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    Context,
    ModelSelector,
    Composer,
    Window,
}

impl Anchor {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Context => "context",
            Self::ModelSelector => "model-selector",
            Self::Composer => "composer",
            Self::Window => "window",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct AnchorRects {
    pub visible_host: PixelRect,
    pub composer: Option<PixelRect>,
    pub context: Option<PixelRect>,
    pub model_selector: Option<PixelRect>,
    pub left_cluster: Option<PixelRect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnchorGeometry {
    pub anchor: Anchor,
    pub reference: PixelRect,
    pub row_center_y: i32,
    pub reference_left: i32,
    pub left_limit_x: i32,
    pub gap_px: i32,
}

pub fn scale_system_dip(dip: f64, dpi: u32) -> i32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    (dip * f64::from(dpi) / 96.0).round() as i32
}

pub fn sanitize_gap(gap_dip: f64) -> f64 {
    if !gap_dip.is_finite() {
        crate::settings::DEFAULT_CONTEXT_GAP_DIP
    } else {
        gap_dip.clamp(
            crate::settings::MIN_CONTEXT_GAP_DIP,
            crate::settings::MAX_CONTEXT_GAP_DIP,
        )
    }
}

fn center_y(rect: PixelRect) -> i32 {
    rect.top + rect.height() / 2
}

fn usable(rect: Option<PixelRect>) -> Option<PixelRect> {
    rect.filter(|rect| rect.is_usable())
}

pub fn resolve_anchor(
    rects: AnchorRects,
    context_gap_dip: f64,
    dpi: u32,
) -> Option<AnchorGeometry> {
    if !rects.visible_host.is_usable() {
        return None;
    }
    let context = usable(rects.context);
    let model = usable(rects.model_selector);
    let composer = usable(rects.composer);
    let (anchor, reference, reference_left, row_center_y) = if let Some(context) = context {
        let row = model.unwrap_or(context);
        (Anchor::Context, context, context.left, center_y(row))
    } else if let Some(model) = model {
        (
            Anchor::ModelSelector,
            model,
            model.left - scale_system_dip(MODEL_RESERVED_DIP, dpi),
            center_y(model),
        )
    } else if let Some(composer) = composer {
        (
            Anchor::Composer,
            composer,
            composer.right - scale_system_dip(COMPOSER_RIGHT_RESERVE_DIP, dpi),
            composer.bottom - scale_system_dip(COMPOSER_BOTTOM_RESERVE_DIP, dpi),
        )
    } else {
        (
            Anchor::Window,
            rects.visible_host,
            rects.visible_host.right - scale_system_dip(WINDOW_RIGHT_RESERVE_DIP, dpi),
            rects.visible_host.bottom - scale_system_dip(WINDOW_BOTTOM_RESERVE_DIP, dpi),
        )
    };
    let left_limit_x = match usable(rects.left_cluster) {
        Some(cluster) => cluster.right + scale_system_dip(MINIMUM_DOCK_GAP_DIP, dpi),
        None => {
            let origin = composer.map_or(rects.visible_host.left, |composer| composer.left);
            origin + scale_system_dip(COMPOSER_LEFT_RESERVE_DIP, dpi)
        }
    };
    let gap_px = scale_system_dip(MINIMUM_DOCK_GAP_DIP, dpi)
        .max(scale_system_dip(sanitize_gap(context_gap_dip), dpi));
    Some(AnchorGeometry {
        anchor,
        reference,
        row_center_y,
        reference_left,
        left_limit_x,
        gap_px,
    })
}

pub fn available_width_px(geometry: &AnchorGeometry) -> i32 {
    geometry
        .reference_left
        .saturating_sub(geometry.gap_px)
        .saturating_sub(geometry.left_limit_x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, width: i32, height: i32) -> PixelRect {
        PixelRect::new(left, top, width, height)
    }

    fn base_rects() -> AnchorRects {
        AnchorRects {
            visible_host: rect(100, 100, 1200, 800),
            composer: Some(rect(300, 800, 900, 60)),
            context: Some(rect(1000, 815, 80, 30)),
            model_selector: Some(rect(860, 815, 120, 30)),
            left_cluster: Some(rect(310, 815, 180, 30)),
        }
    }

    #[test]
    fn context_is_the_first_rung() {
        let geometry = resolve_anchor(base_rects(), 10.0, 96).unwrap();
        assert_eq!(geometry.anchor, Anchor::Context);
        assert_eq!(geometry.reference_left, 1000);
        assert_eq!(geometry.row_center_y, 830);
        assert_eq!(geometry.gap_px, 10);
        assert_eq!(geometry.left_limit_x, 494);
        assert_eq!(available_width_px(&geometry), 496);
    }

    #[test]
    fn gap_has_a_floor_and_a_clamp() {
        let mut rects = base_rects();
        rects.context = Some(rect(1000, 815, 80, 30));
        assert_eq!(resolve_anchor(rects, 0.0, 96).unwrap().gap_px, 4);
        assert_eq!(resolve_anchor(rects, -20.0, 96).unwrap().gap_px, 4);
        assert_eq!(resolve_anchor(rects, 48.0, 96).unwrap().gap_px, 48);
        assert_eq!(resolve_anchor(rects, 200.0, 96).unwrap().gap_px, 48);
        assert_eq!(resolve_anchor(rects, f64::NAN, 96).unwrap().gap_px, 10);
        assert_eq!(resolve_anchor(rects, 10.0, 120).unwrap().gap_px, 13);
    }

    #[test]
    fn model_selector_is_the_second_rung() {
        let mut rects = base_rects();
        rects.context = None;
        let geometry = resolve_anchor(rects, 10.0, 96).unwrap();
        assert_eq!(geometry.anchor, Anchor::ModelSelector);
        assert_eq!(geometry.reference_left, 840);
        assert_eq!(geometry.row_center_y, 830);
        assert_eq!(
            resolve_anchor(rects, 10.0, 120).unwrap().reference_left,
            860 - 25
        );
    }

    #[test]
    fn composer_and_window_are_the_last_rungs() {
        let mut rects = base_rects();
        rects.context = None;
        rects.model_selector = None;
        let geometry = resolve_anchor(rects, 10.0, 96).unwrap();
        assert_eq!(geometry.anchor, Anchor::Composer);
        assert_eq!(geometry.reference_left, 1200 - 261);
        assert_eq!(geometry.row_center_y, 860 - 22);

        rects.composer = None;
        rects.left_cluster = None;
        let geometry = resolve_anchor(rects, 10.0, 96).unwrap();
        assert_eq!(geometry.anchor, Anchor::Window);
        assert_eq!(geometry.reference_left, 1300 - 432);
        assert_eq!(geometry.row_center_y, 900 - 41);
        assert_eq!(geometry.left_limit_x, 100 + 160);
    }

    #[test]
    fn left_limit_falls_back_to_composer_then_host() {
        let mut rects = base_rects();
        rects.left_cluster = None;
        let geometry = resolve_anchor(rects, 10.0, 96).unwrap();
        assert_eq!(geometry.left_limit_x, 300 + 160);

        rects.composer = None;
        let geometry = resolve_anchor(rects, 10.0, 96).unwrap();
        assert_eq!(geometry.left_limit_x, 100 + 160);

        let mut scaled = base_rects();
        scaled.left_cluster = Some(rect(310, 815, 180, 30));
        assert_eq!(
            resolve_anchor(scaled, 10.0, 144).unwrap().left_limit_x,
            490 + 6
        );
    }

    #[test]
    fn unusable_rects_are_skipped_and_empty_host_is_rejected() {
        let mut rects = base_rects();
        rects.context = Some(rect(-32000, -32000, 80, 30));
        assert_eq!(
            resolve_anchor(rects, 10.0, 96).unwrap().anchor,
            Anchor::ModelSelector
        );

        let mut empty = base_rects();
        empty.visible_host = PixelRect::default();
        assert_eq!(resolve_anchor(empty, 10.0, 96), None);
        empty.visible_host = rect(100, 100, 1200, 800);
        empty.composer = Some(PixelRect::from_edges(300, 800, 300, 860));
        empty.context = None;
        empty.model_selector = None;
        assert_eq!(
            resolve_anchor(empty, 10.0, 96).unwrap().anchor,
            Anchor::Window
        );
    }

    #[test]
    fn row_center_prefers_the_model_selector_when_both_exist() {
        let mut rects = base_rects();
        rects.model_selector = Some(rect(860, 800, 120, 20));
        rects.context = Some(rect(1000, 815, 80, 30));
        assert_eq!(resolve_anchor(rects, 10.0, 96).unwrap().row_center_y, 810);
    }
}
