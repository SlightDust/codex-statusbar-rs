use crate::host::PixelRect;
use crate::locator::model::{AnchorGeometry, scale_system_dip};

pub const CAPSULE_HEIGHT_DIP: f64 = 22.0;
pub const CAPSULE_PADDING_X_DIP: f64 = 6.0;
pub const MINIMUM_VISIBLE_DIP: f64 = 12.0;
pub const VARIANT_COUNT: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HideReason {
    NoSpace,
}

impl HideReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoSpace => "no-space",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutDecision {
    Show { variant: usize, rect: PixelRect },
    Hide(HideReason),
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ResponsiveState {
    last_reference: Option<PixelRect>,
    level: usize,
}

impl ResponsiveState {
    pub fn level(&self) -> usize {
        self.level
    }

    pub fn reset(&mut self) {
        self.last_reference = None;
        self.level = 0;
    }
}

pub fn capsule_width(text_width_px: i32, dpi: u32) -> i32 {
    text_width_px + 2 * scale_system_dip(CAPSULE_PADDING_X_DIP, dpi)
}

pub fn capsule_height(dpi: u32) -> i32 {
    scale_system_dip(CAPSULE_HEIGHT_DIP, dpi)
}

pub fn choose_variant(
    widths_px: &[i32; VARIANT_COUNT],
    available_px: i32,
    dpi: u32,
    reference: PixelRect,
    state: &mut ResponsiveState,
) -> Option<usize> {
    let mut chosen = None;
    for (index, text_width) in widths_px.iter().enumerate() {
        if capsule_width(*text_width, dpi) <= available_px {
            chosen = Some(index);
            break;
        }
    }
    let moved = state.last_reference.is_some_and(|last| last != reference);
    let chosen = match chosen {
        Some(index) if moved && index > state.level => Some(state.level.min(VARIANT_COUNT - 1)),
        other => other,
    };
    state.last_reference = Some(reference);
    state.level = chosen.unwrap_or(VARIANT_COUNT);
    chosen
}

fn clamp_axis(
    position: i32,
    size: i32,
    area_origin: i32,
    area_size: i32,
    minimum_visible: i32,
) -> i32 {
    if size <= area_size {
        return position.clamp(area_origin, area_origin + area_size - size);
    }
    let keep = minimum_visible.max(1).min(area_size);
    position.clamp(area_origin + keep - size, area_origin + area_size - keep)
}

pub fn clamp_to_working_area(
    desired: PixelRect,
    working_area: PixelRect,
    minimum_visible: i32,
) -> PixelRect {
    if working_area.is_empty() {
        return desired;
    }
    let left = clamp_axis(
        desired.left,
        desired.width(),
        working_area.left,
        working_area.width(),
        minimum_visible,
    );
    let top = clamp_axis(
        desired.top,
        desired.height(),
        working_area.top,
        working_area.height(),
        minimum_visible,
    );
    PixelRect::new(left, top, desired.width(), desired.height())
}

pub struct LayoutRequest<'a> {
    pub widths_px: &'a [i32; VARIANT_COUNT],
    pub geometry: &'a AnchorGeometry,
    pub working_area: PixelRect,
    pub dpi: u32,
    pub offset_y_px: i32,
}

pub fn compute_layout(request: &LayoutRequest<'_>, state: &mut ResponsiveState) -> LayoutDecision {
    let available = request
        .geometry
        .reference_left
        .saturating_sub(request.geometry.gap_px)
        .saturating_sub(request.geometry.left_limit_x);
    let Some(variant) = choose_variant(
        request.widths_px,
        available,
        request.dpi,
        request.geometry.reference,
        state,
    ) else {
        return LayoutDecision::Hide(HideReason::NoSpace);
    };
    let width = capsule_width(request.widths_px[variant], request.dpi);
    let height = capsule_height(request.dpi);
    let desired_x = request.geometry.reference_left - request.geometry.gap_px - width;
    let x = desired_x.max(request.geometry.left_limit_x);
    let y = request.geometry.row_center_y - height / 2 + request.offset_y_px;
    let rect = clamp_to_working_area(
        PixelRect::new(x, y, width, height),
        request.working_area,
        scale_system_dip(MINIMUM_VISIBLE_DIP, request.dpi),
    );
    LayoutDecision::Show { variant, rect }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locator::model::Anchor;

    fn geometry() -> AnchorGeometry {
        AnchorGeometry {
            anchor: Anchor::Context,
            reference: PixelRect::new(1000, 815, 80, 30),
            row_center_y: 830,
            reference_left: 1000,
            left_limit_x: 494,
            gap_px: 10,
        }
    }

    fn widths(text: [i32; 4]) -> [i32; 4] {
        text
    }

    #[test]
    fn picks_the_first_variant_that_fits() {
        let mut state = ResponsiveState::default();
        let request = LayoutRequest {
            widths_px: &widths([240, 180, 140, 90]),
            geometry: &geometry(),
            working_area: PixelRect::new(0, 0, 1920, 1080),
            dpi: 96,
            offset_y_px: 0,
        };
        assert_eq!(
            compute_layout(&request, &mut state),
            LayoutDecision::Show {
                variant: 0,
                rect: PixelRect::new(1000 - 10 - 252, 830 - 11, 252, 22)
            }
        );
        assert_eq!(state.level(), 0);
    }

    #[test]
    fn degrades_as_the_budget_shrinks_and_hides_when_nothing_fits() {
        let widths_px = widths([240, 180, 140, 90]);
        let working_area = PixelRect::new(0, 0, 1920, 1080);
        let mut state = ResponsiveState::default();

        let mut tight = geometry();
        tight.left_limit_x = 1000 - 10 - 200;
        let request = LayoutRequest {
            widths_px: &widths_px,
            geometry: &tight,
            working_area,
            dpi: 96,
            offset_y_px: 0,
        };
        assert!(matches!(
            compute_layout(&request, &mut state),
            LayoutDecision::Show { variant: 1, .. }
        ));

        let mut tighter = geometry();
        tighter.left_limit_x = 1000 - 10 - 170;
        let request = LayoutRequest {
            widths_px: &widths_px,
            geometry: &tighter,
            working_area,
            dpi: 96,
            offset_y_px: 0,
        };
        assert!(matches!(
            compute_layout(&request, &mut state),
            LayoutDecision::Show { variant: 2, .. }
        ));

        tighter.left_limit_x = 1000 - 10 - 120;
        let request = LayoutRequest {
            widths_px: &widths_px,
            geometry: &tighter,
            working_area,
            dpi: 96,
            offset_y_px: 0,
        };
        assert!(matches!(
            compute_layout(&request, &mut state),
            LayoutDecision::Show { variant: 3, .. }
        ));

        tighter.left_limit_x = 1000 - 10 - 50;
        let request = LayoutRequest {
            widths_px: &widths_px,
            geometry: &tighter,
            working_area,
            dpi: 96,
            offset_y_px: 0,
        };
        assert_eq!(
            compute_layout(&request, &mut state),
            LayoutDecision::Hide(HideReason::NoSpace)
        );
        assert_eq!(state.level(), VARIANT_COUNT);
    }

    #[test]
    fn hysteresis_holds_the_level_until_the_reference_settles() {
        let widths_px = widths([240, 180, 140, 90]);
        let working_area = PixelRect::new(0, 0, 1920, 1080);
        let mut state = ResponsiveState::default();

        let mut frame = geometry();
        frame.left_limit_x = 1000 - 10 - 200;
        let request = LayoutRequest {
            widths_px: &widths_px,
            geometry: &frame,
            working_area,
            dpi: 96,
            offset_y_px: 0,
        };
        assert!(matches!(
            compute_layout(&request, &mut state),
            LayoutDecision::Show { variant: 1, .. }
        ));

        let mut narrowed = frame;
        narrowed.left_limit_x = 1000 - 10 - 150;
        narrowed.reference = narrowed.reference.translated(3, 0);
        let request = LayoutRequest {
            widths_px: &widths_px,
            geometry: &narrowed,
            working_area,
            dpi: 96,
            offset_y_px: 0,
        };
        assert!(matches!(
            compute_layout(&request, &mut state),
            LayoutDecision::Show { variant: 1, .. }
        ));

        let request = LayoutRequest {
            widths_px: &widths_px,
            geometry: &narrowed,
            working_area,
            dpi: 96,
            offset_y_px: 0,
        };
        assert!(matches!(
            compute_layout(&request, &mut state),
            LayoutDecision::Show { variant: 3, .. }
        ));

        let mut widened = narrowed;
        widened.left_limit_x = 1000 - 10 - 300;
        widened.reference = widened.reference.translated(3, 0);
        let request = LayoutRequest {
            widths_px: &widths_px,
            geometry: &widened,
            working_area,
            dpi: 96,
            offset_y_px: 0,
        };
        assert!(matches!(
            compute_layout(&request, &mut state),
            LayoutDecision::Show { variant: 0, .. }
        ));
    }

    #[test]
    fn scales_with_dpi_and_applies_the_comparison_offset() {
        let mut state = ResponsiveState::default();
        let mut geometry = geometry();
        geometry.reference_left = 2000;
        geometry.row_center_y = 1060;
        geometry.left_limit_x = 900;
        geometry.gap_px = 15;
        let request = LayoutRequest {
            widths_px: &widths([360, 270, 210, 135]),
            geometry: &geometry,
            working_area: PixelRect::new(0, 0, 2560, 1440),
            dpi: 144,
            offset_y_px: 32,
        };
        let LayoutDecision::Show { variant, rect } = compute_layout(&request, &mut state) else {
            panic!("expected a visible strip");
        };
        assert_eq!(variant, 0);
        assert_eq!(rect.width(), 360 + 18);
        assert_eq!(rect.height(), 33);
        assert_eq!(rect.left, 2000 - 15 - 378);
        assert_eq!(rect.top, 1060 - 16 + 32);
    }

    #[test]
    fn keeps_the_strip_inside_the_working_area() {
        let mut state = ResponsiveState::default();
        let mut geometry = geometry();
        geometry.reference_left = 200;
        geometry.left_limit_x = 0;
        geometry.row_center_y = 5;
        let request = LayoutRequest {
            widths_px: &widths([240, 180, 140, 90]),
            geometry: &geometry,
            working_area: PixelRect::new(0, 0, 1920, 1080),
            dpi: 96,
            offset_y_px: 0,
        };
        let LayoutDecision::Show { rect, .. } = compute_layout(&request, &mut state) else {
            panic!("expected a visible strip");
        };
        assert!(rect.left >= 0);
        assert!(rect.top >= 0);
        assert!(rect.right <= 1920);
        assert!(rect.bottom <= 1080);
    }

    #[test]
    fn oversized_strip_keeps_a_minimum_visible_slice() {
        let desired = PixelRect::new(-500, -500, 100, 40);
        let area = PixelRect::new(0, 0, 80, 30);
        let clamped = clamp_to_working_area(desired, area, 12);
        assert_eq!(clamped.left, 12 - 100);
        assert_eq!(clamped.top, 12 - 40);
        assert_eq!(clamped.width(), 100);
        assert_eq!(clamped.height(), 40);
        assert_eq!(
            clamp_to_working_area(desired, PixelRect::default(), 12),
            desired
        );
    }
}
