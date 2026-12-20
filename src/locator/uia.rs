use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement, IUIAutomationTreeWalker,
    UIA_ButtonControlTypeId, UIA_ExpandCollapsePatternId, UIA_ImageControlTypeId,
};
use windows::core::Interface;

use crate::host::PixelRect;
use crate::locator::model::{AnchorRects, MAX_COMPOSER_CHILDREN, MAX_DEPTH, MAX_VISITED};

const COMPOSER_CLASS: &str = "ProseMirror";
const CONTEXT_NAME_KEYWORDS: [&str; 4] = [
    "上下文用量",
    "Context usage",
    "Context window",
    "context window",
];
const CONTEXT_CLASS_FRAGMENT: &str = "codex-description";
const UIA_TIMEOUT_MS: u32 = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocatorOutcome {
    Located,
    Lost,
    Failed(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocatorResult {
    pub rects: AnchorRects,
    pub outcome: LocatorOutcome,
    pub moved: bool,
}

pub struct UiaLocator {
    automation: std::mem::ManuallyDrop<IUIAutomation>,
    walker: std::mem::ManuallyDrop<IUIAutomationTreeWalker>,
    composer: Option<IUIAutomationElement>,
    context: Option<IUIAutomationElement>,
    model_selector: Option<IUIAutomationElement>,
    last_rects: AnchorRects,
    composer_rect: Option<PixelRect>,
    context_rect: Option<PixelRect>,
    model_rect: Option<PixelRect>,
    left_cluster_rect: Option<PixelRect>,
}

unsafe impl Send for UiaLocator {}

fn rect_from(raw: RECT) -> Option<PixelRect> {
    let rect = PixelRect::from_edges(raw.left, raw.top, raw.right, raw.bottom);
    rect.is_usable().then_some(rect)
}

fn current_rect(element: &IUIAutomationElement) -> Option<PixelRect> {
    let raw = unsafe { element.CurrentBoundingRectangle() }.ok()?;
    rect_from(raw)
}

fn class_name(element: &IUIAutomationElement) -> String {
    unsafe { element.CurrentClassName() }
        .map(|text| String::from_utf16_lossy(&text))
        .unwrap_or_default()
}

fn has_class_token(class_name: &str, token: &str) -> bool {
    class_name
        .split(|character: char| character.is_ascii_whitespace())
        .any(|part| part == token)
}

fn control_type(element: &IUIAutomationElement) -> i32 {
    unsafe { element.CurrentControlType() }
        .map(|value| value.0)
        .unwrap_or(0)
}

fn name_matches_context(name: &str) -> bool {
    let lowered = name.to_lowercase();
    CONTEXT_NAME_KEYWORDS
        .iter()
        .any(|keyword| lowered.contains(&keyword.to_lowercase()))
}

fn is_context_indicator(element: &IUIAutomationElement) -> bool {
    if control_type(element) != UIA_ImageControlTypeId.0 {
        return false;
    }
    let name = unsafe { element.CurrentName() }
        .map(|text| String::from_utf16_lossy(&text))
        .unwrap_or_default();
    if name_matches_context(&name) {
        return true;
    }
    class_name(element)
        .to_lowercase()
        .contains(CONTEXT_CLASS_FRAGMENT)
}

fn is_button(element: &IUIAutomationElement) -> bool {
    control_type(element) == UIA_ButtonControlTypeId.0
}

fn is_expandable(element: &IUIAutomationElement) -> bool {
    unsafe { element.GetCurrentPattern(UIA_ExpandCollapsePatternId) }.is_ok()
}

impl UiaLocator {
    pub fn new() -> Result<Self, &'static str> {
        let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if initialized.is_err() {
            return Err("com-init");
        }
        let automation: IUIAutomation =
            match unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) } {
                Ok(automation) => automation,
                Err(_) => {
                    unsafe { CoUninitialize() };
                    return Err("uia-create");
                }
            };
        if let Ok(automation2) = automation.cast::<IUIAutomation2>() {
            let _ = unsafe { automation2.SetConnectionTimeout(UIA_TIMEOUT_MS) };
            let _ = unsafe { automation2.SetTransactionTimeout(UIA_TIMEOUT_MS) };
        }
        let walker = match unsafe { automation.ControlViewWalker() } {
            Ok(walker) => walker,
            Err(_) => {
                drop(automation);
                unsafe { CoUninitialize() };
                return Err("uia-walker");
            }
        };
        Ok(Self {
            automation: std::mem::ManuallyDrop::new(automation),
            walker: std::mem::ManuallyDrop::new(walker),
            composer: None,
            context: None,
            model_selector: None,
            last_rects: AnchorRects::default(),
            composer_rect: None,
            context_rect: None,
            model_rect: None,
            left_cluster_rect: None,
        })
    }

    pub fn locate(&mut self, host_handle: usize, visible_host: PixelRect) -> LocatorResult {
        self.clear_elements();
        if !visible_host.is_usable() {
            return self.lost();
        }
        let root = match unsafe {
            self.automation
                .ElementFromHandle(HWND(host_handle as *mut c_void))
        } {
            Ok(root) => root,
            Err(_) => return self.failed("no-root"),
        };
        let Some(prosemirror) = self.find_prosemirror(&root) else {
            return self.lost();
        };
        let Ok(composer) = (unsafe { self.walker.GetParentElement(&prosemirror) }) else {
            return self.failed("no-composer");
        };
        self.composer_rect = current_rect(&composer);
        self.composer = Some(composer.clone());
        self.scan_composer_children(&composer);
        let previous = self.last_rects;
        let mut result = self.build_result(visible_host, LocatorOutcome::Located);
        result.moved = previous.context != result.rects.context
            || previous.model_selector != result.rects.model_selector
            || previous.composer != result.rects.composer
            || previous.left_cluster != result.rects.left_cluster;
        result
    }

    pub fn revalidate(&mut self, visible_host: PixelRect) -> LocatorResult {
        if !visible_host.is_usable() {
            return self.lost();
        }
        if self.context.is_none() && self.model_selector.is_none() && self.composer.is_none() {
            return self.lost();
        }
        if let Some(context) = self.context.as_ref() {
            match current_rect(context) {
                Some(rect) => self.context_rect = Some(rect),
                None => return self.lost(),
            }
        }
        if let Some(model) = self.model_selector.as_ref() {
            self.model_rect = current_rect(model);
        }
        if let Some(composer) = self.composer.as_ref() {
            self.composer_rect = current_rect(composer);
        }
        let previous = self.last_rects;
        let mut result = self.build_result(visible_host, LocatorOutcome::Located);
        result.moved = previous.context != result.rects.context
            || previous.model_selector != result.rects.model_selector
            || previous.composer != result.rects.composer
            || previous.left_cluster != result.rects.left_cluster;
        result
    }

    pub fn has_reference(&self) -> bool {
        self.context.is_some() || self.model_selector.is_some() || self.composer.is_some()
    }

    fn lost(&mut self) -> LocatorResult {
        self.clear_elements();
        self.last_rects = AnchorRects::default();
        LocatorResult {
            rects: AnchorRects::default(),
            outcome: LocatorOutcome::Lost,
            moved: false,
        }
    }

    fn failed(&mut self, category: &'static str) -> LocatorResult {
        LocatorResult {
            rects: self.last_rects,
            outcome: LocatorOutcome::Failed(category),
            moved: false,
        }
    }

    fn clear_elements(&mut self) {
        self.composer = None;
        self.context = None;
        self.model_selector = None;
        self.composer_rect = None;
        self.context_rect = None;
        self.model_rect = None;
        self.left_cluster_rect = None;
    }

    fn find_prosemirror(&self, root: &IUIAutomationElement) -> Option<IUIAutomationElement> {
        let mut visited = 0u32;
        let mut stack: Vec<(IUIAutomationElement, u32)> = vec![(root.clone(), 0)];
        while let Some((element, depth)) = stack.pop() {
            visited += 1;
            if visited > MAX_VISITED {
                return None;
            }
            if has_class_token(&class_name(&element), COMPOSER_CLASS) {
                return Some(element);
            }
            if depth >= MAX_DEPTH {
                continue;
            }
            let mut children = Vec::new();
            let Ok(mut child) = (unsafe { self.walker.GetFirstChildElement(&element) }) else {
                continue;
            };
            loop {
                children.push(child.clone());
                match unsafe { self.walker.GetNextSiblingElement(&child) } {
                    Ok(next) => child = next,
                    Err(_) => break,
                }
            }
            for child in children.into_iter().rev() {
                stack.push((child, depth + 1));
            }
        }
        None
    }

    fn scan_composer_children(&mut self, composer: &IUIAutomationElement) {
        let Ok(mut child) = (unsafe { self.walker.GetFirstChildElement(composer) }) else {
            return;
        };
        let mut index = 0u32;
        let mut context_rect: Option<PixelRect> = None;
        let mut context_index: Option<u32> = None;
        let mut buttons: Vec<(u32, PixelRect, IUIAutomationElement, bool)> = Vec::new();
        let mut images: Vec<(u32, PixelRect)> = Vec::new();
        while index < MAX_COMPOSER_CHILDREN {
            let rect = current_rect(&child);
            if let Some(rect) = rect {
                if is_context_indicator(&child) {
                    self.context = Some(child.clone());
                    context_rect = Some(rect);
                    context_index = Some(index);
                }
                if is_button(&child) {
                    let expandable = is_expandable(&child);
                    buttons.push((index, rect, child.clone(), expandable));
                }
                if control_type(&child) == UIA_ImageControlTypeId.0 {
                    images.push((index, rect));
                }
            }
            index += 1;
            match unsafe { self.walker.GetNextSiblingElement(&child) } {
                Ok(next) => child = next,
                Err(_) => break,
            }
        }
        self.context_rect = context_rect;
        let model = match context_rect {
            Some(context_rect) => buttons
                .iter()
                .filter(|(_, rect, _, expandable)| *expandable && rect.left >= context_rect.left)
                .min_by_key(|(_, rect, _, _)| rect.left),
            None => buttons
                .iter()
                .filter(|(_, _, _, expandable)| *expandable)
                .max_by_key(|(_, rect, _, _)| rect.left),
        };
        if let Some((model_index, rect, element, _)) = model {
            self.model_rect = Some(*rect);
            self.model_selector = Some(element.clone());
            let row = context_rect.unwrap_or(*rect);
            let cutoff = context_index.unwrap_or(*model_index);
            let mut cluster: Option<PixelRect> = None;
            for (button_index, rect, _, _) in &buttons {
                if *button_index >= cutoff || rect.height() <= 1 {
                    continue;
                }
                if rect.bottom < row.top || rect.top > row.bottom {
                    continue;
                }
                cluster = Some(match cluster {
                    Some(existing) => PixelRect::from_edges(
                        existing.left,
                        existing.top.min(rect.top),
                        existing.right.max(rect.right),
                        existing.bottom.max(rect.bottom),
                    ),
                    None => *rect,
                });
            }
            for (image_index, rect) in &images {
                if *image_index >= cutoff || rect.height() <= 1 {
                    continue;
                }
                if rect.bottom < row.top || rect.top > row.bottom {
                    continue;
                }
                cluster = Some(match cluster {
                    Some(existing) => PixelRect::from_edges(
                        existing.left,
                        existing.top.min(rect.top),
                        existing.right.max(rect.right),
                        existing.bottom.max(rect.bottom),
                    ),
                    None => *rect,
                });
            }
            if let Some(cluster) = cluster {
                let left = self
                    .composer_rect
                    .map_or(cluster.left, |composer| composer.left);
                self.left_cluster_rect = Some(PixelRect::from_edges(
                    left,
                    cluster.top,
                    cluster.right,
                    cluster.bottom,
                ));
            }
        } else if let Some(context_rect) = context_rect {
            let row = context_rect;
            let mut cluster: Option<PixelRect> = None;
            for (button_index, rect, _, _) in &buttons {
                if *button_index >= context_index.unwrap_or(u32::MAX) || rect.height() <= 1 {
                    continue;
                }
                if rect.bottom < row.top || rect.top > row.bottom {
                    continue;
                }
                cluster = Some(match cluster {
                    Some(existing) => PixelRect::from_edges(
                        existing.left,
                        existing.top.min(rect.top),
                        existing.right.max(rect.right),
                        existing.bottom.max(rect.bottom),
                    ),
                    None => *rect,
                });
            }
            if let Some(cluster) = cluster {
                let left = self
                    .composer_rect
                    .map_or(cluster.left, |composer| composer.left);
                self.left_cluster_rect = Some(PixelRect::from_edges(
                    left,
                    cluster.top,
                    cluster.right,
                    cluster.bottom,
                ));
            }
        }
    }

    fn build_result(&mut self, visible_host: PixelRect, outcome: LocatorOutcome) -> LocatorResult {
        let rects = AnchorRects {
            visible_host,
            composer: self.composer_rect,
            context: self.context_rect,
            model_selector: self.model_rect,
            left_cluster: self.left_cluster_rect,
        };
        self.last_rects = rects;
        LocatorResult {
            rects,
            outcome,
            moved: false,
        }
    }
}

impl Drop for UiaLocator {
    fn drop(&mut self) {
        self.clear_elements();
        unsafe {
            std::mem::ManuallyDrop::drop(&mut self.walker);
            std::mem::ManuallyDrop::drop(&mut self.automation);
            CoUninitialize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composer_class_is_matched_as_a_whitespace_token() {
        assert!(has_class_token("ProseMirror", "ProseMirror"));
        assert!(has_class_token(
            "ProseMirror ProseMirror-focused",
            "ProseMirror"
        ));
        assert!(has_class_token("  ProseMirror\tfoo", "ProseMirror"));
        assert!(!has_class_token("ProseMirror-focused", "ProseMirror"));
        assert!(!has_class_token("notProseMirror", "ProseMirror"));
        assert!(!has_class_token("", "ProseMirror"));
    }

    #[test]
    fn context_keywords_match_case_insensitively() {
        assert!(name_matches_context("上下文用量：6%"));
        assert!(name_matches_context("Context usage 12%"));
        assert!(name_matches_context("Context window"));
        assert!(!name_matches_context("听写"));
        assert!(!name_matches_context(""));
    }
}
