pub const PACKAGE_FAMILY_PREFIX: &str = "OpenAI.Codex_";
pub const MSIX_PATH_FRAGMENT: &str = "\\WindowsApps\\OpenAI.Codex_";
pub const CHROMIUM_TOP_LEVEL_CLASS: &str = "Chrome_WidgetWin_1";
pub const MIN_HOST_WIDTH: i32 = 500;
pub const MIN_HOST_HEIGHT: i32 = 400;
pub const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
pub const WS_EX_LAYERED: u32 = 0x0008_0000;
pub const UNUSABLE_COORDINATE: i32 = -30000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PixelRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PixelRect {
    pub fn new(left: i32, top: i32, width: i32, height: i32) -> Self {
        Self {
            left,
            top,
            right: left.saturating_add(width),
            bottom: top.saturating_add(height),
        }
    }

    pub fn from_edges(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    pub fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    pub fn is_empty(self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    pub fn area(self) -> i64 {
        i64::from(self.width().max(0)) * i64::from(self.height().max(0))
    }

    pub fn is_usable(self) -> bool {
        !self.is_empty() && self.left > UNUSABLE_COORDINATE && self.top > UNUSABLE_COORDINATE
    }

    pub fn intersects(self, other: Self) -> bool {
        self.left < other.right
            && other.left < self.right
            && self.top < other.bottom
            && other.top < self.bottom
    }

    pub fn intersect(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    pub fn translated(self, dx: i32, dy: i32) -> Self {
        Self {
            left: self.left.saturating_add(dx),
            top: self.top.saturating_add(dy),
            right: self.right.saturating_add(dx),
            bottom: self.bottom.saturating_add(dy),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessIdentity<'a> {
    pub image_name: Option<&'a str>,
    pub package_family: Option<&'a str>,
    pub image_path_has_msix_fragment: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedIdentity {
    pub image_name: Option<String>,
    pub package_family: Option<String>,
    pub image_path_has_msix_fragment: bool,
}

impl OwnedIdentity {
    pub fn as_identity(&self) -> ProcessIdentity<'_> {
        ProcessIdentity {
            image_name: self.image_name.as_deref(),
            package_family: self.package_family.as_deref(),
            image_path_has_msix_fragment: self.image_path_has_msix_fragment,
        }
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

fn is_candidate_name(name: &str) -> bool {
    let stem = name
        .rsplit_once('.')
        .filter(|(_, extension)| extension.eq_ignore_ascii_case("exe"))
        .map_or(name, |(stem, _)| stem);
    stem.eq_ignore_ascii_case("ChatGPT") || stem.eq_ignore_ascii_case("Codex")
}

pub fn is_codex_desktop(identity: ProcessIdentity<'_>) -> bool {
    if let Some(name) = non_empty(identity.image_name)
        && !is_candidate_name(name)
    {
        return false;
    }
    if let Some(family) = non_empty(identity.package_family) {
        return family.len() >= PACKAGE_FAMILY_PREFIX.len()
            && family
                .get(..PACKAGE_FAMILY_PREFIX.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(PACKAGE_FAMILY_PREFIX));
    }
    identity.image_path_has_msix_fragment
}

pub fn explain_rejection(identity: ProcessIdentity<'_>) -> &'static str {
    if let Some(name) = non_empty(identity.image_name)
        && !is_candidate_name(name)
    {
        return "name-mismatch";
    }
    if non_empty(identity.package_family).is_some() {
        return "package-mismatch";
    }
    if !identity.image_path_has_msix_fragment {
        return "no-msix-path";
    }
    "accepted"
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowFacts {
    pub handle: usize,
    pub process_id: u32,
    pub is_codex_process: bool,
    pub is_visible: bool,
    pub is_minimized: bool,
    pub owner_handle: usize,
    pub ex_style: u32,
    pub bounds: PixelRect,
    pub class_is_chromium: bool,
}

impl WindowFacts {
    fn is_host(&self) -> bool {
        self.is_visible
            && !self.is_minimized
            && self.owner_handle == 0
            && self.class_is_chromium
            && self.bounds.width() >= MIN_HOST_WIDTH
            && self.bounds.height() >= MIN_HOST_HEIGHT
            && self.ex_style & (WS_EX_TOOLWINDOW | WS_EX_LAYERED) == 0
    }
}

pub fn select_host(candidates: &[WindowFacts], foreground: usize) -> Option<WindowFacts> {
    let foreground = candidates.iter().find(|item| item.handle == foreground)?;
    if !foreground.is_codex_process || !foreground.is_visible {
        return None;
    }
    candidates
        .iter()
        .filter(|item| item.process_id == foreground.process_id && item.is_codex_process)
        .filter(|item| item.is_host())
        .min_by(|left, right| {
            right
                .bounds
                .area()
                .cmp(&left.bounds.area())
                .then_with(|| left.handle.cmp(&right.handle))
        })
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity<'a>(
        name: Option<&'a str>,
        family: Option<&'a str>,
        msix: bool,
    ) -> ProcessIdentity<'a> {
        ProcessIdentity {
            image_name: name,
            package_family: family,
            image_path_has_msix_fragment: msix,
        }
    }

    #[test]
    fn identity_accepts_only_the_codex_package() {
        assert!(is_codex_desktop(identity(
            Some("ChatGPT.exe"),
            Some("OpenAI.Codex_2p2nqsd0c76g0"),
            true
        )));
        assert!(is_codex_desktop(identity(Some("codex.exe"), None, true)));
        assert!(!is_codex_desktop(identity(
            Some("ChatGPT.exe"),
            Some("OpenAI.ChatGPT-Desktop_abc"),
            true
        )));
        assert!(!is_codex_desktop(identity(
            Some("ChatGPT.exe"),
            Some("OpenAI.Codex"),
            false
        )));
        assert!(!is_codex_desktop(identity(
            Some("ChatGPT.exe"),
            None,
            false
        )));
        assert!(!is_codex_desktop(identity(Some("Codex.exe"), None, false)));
        assert!(!is_codex_desktop(identity(Some("notepad.exe"), None, true)));
        assert!(!is_codex_desktop(identity(Some("codex"), None, false)));
        assert!(!is_codex_desktop(identity(None, None, false)));
        assert!(is_codex_desktop(identity(
            None,
            Some("openai.codex_x"),
            false
        )));
        assert_eq!(
            explain_rejection(identity(Some("notepad.exe"), None, false)),
            "name-mismatch"
        );
        assert_eq!(
            explain_rejection(identity(
                Some("ChatGPT.exe"),
                Some("OpenAI.ChatGPT_Desktop"),
                false
            )),
            "package-mismatch"
        );
        assert_eq!(
            explain_rejection(identity(Some("Codex.exe"), None, false)),
            "no-msix-path"
        );
        assert_eq!(
            explain_rejection(identity(Some("Codex.exe"), None, true)),
            "accepted"
        );
    }

    fn facts(handle: usize, pid: u32) -> WindowFacts {
        WindowFacts {
            handle,
            process_id: pid,
            is_codex_process: true,
            is_visible: true,
            is_minimized: false,
            owner_handle: 0,
            ex_style: 0,
            bounds: PixelRect::new(100, 100, 1000, 800),
            class_is_chromium: true,
        }
    }

    #[test]
    fn selects_the_largest_valid_host_of_the_foreground_process() {
        let main = facts(10, 100);
        let mut smaller = facts(11, 100);
        smaller.bounds = PixelRect::new(0, 0, 800, 600);
        let candidates = vec![main, smaller];
        assert_eq!(
            select_host(&candidates, 11).map(|host| host.handle),
            Some(10)
        );

        let mut twin = facts(9, 100);
        twin.bounds = main.bounds;
        let candidates = vec![main, twin];
        assert_eq!(
            select_host(&candidates, 10).map(|host| host.handle),
            Some(9)
        );
    }

    #[test]
    fn rejects_non_codex_or_invisible_foreground() {
        let mut foreground = facts(10, 100);
        foreground.is_codex_process = false;
        assert_eq!(select_host(&[foreground], 10), None);
        let mut hidden = facts(10, 100);
        hidden.is_visible = false;
        assert_eq!(select_host(&[hidden], 10), None);
        assert_eq!(select_host(&[facts(10, 100)], 99), None);
    }

    #[test]
    fn host_filter_matches_reference_conditions() {
        let base = facts(10, 100);
        assert_eq!(select_host(&[base], 10).map(|host| host.handle), Some(10));

        let mut minimized = base;
        minimized.is_minimized = true;
        assert_eq!(select_host(&[minimized], 10), None);

        let mut owned = base;
        owned.owner_handle = 5;
        assert_eq!(select_host(&[owned], 10), None);

        let mut class = base;
        class.class_is_chromium = false;
        assert_eq!(select_host(&[class], 10), None);

        let mut narrow = base;
        narrow.bounds = PixelRect::new(0, 0, 499, 800);
        assert_eq!(select_host(&[narrow], 10), None);

        let mut short = base;
        short.bounds = PixelRect::new(0, 0, 800, 399);
        assert_eq!(select_host(&[short], 10), None);

        let mut tool = base;
        tool.ex_style = WS_EX_TOOLWINDOW;
        assert_eq!(select_host(&[tool], 10), None);

        let mut layered = base;
        layered.ex_style = WS_EX_LAYERED;
        assert_eq!(select_host(&[layered], 10), None);

        let mut other_process = facts(20, 200);
        other_process.bounds = PixelRect::new(0, 0, 2000, 1500);
        let candidates = vec![base, other_process];
        assert_eq!(
            select_host(&candidates, 10).map(|host| host.handle),
            Some(10)
        );
    }

    #[test]
    fn pixel_rect_operations_handle_sentinels_and_edges() {
        let rect = PixelRect::from_edges(10, 20, 110, 70);
        assert_eq!((rect.width(), rect.height(), rect.area()), (100, 50, 5000));
        assert!(rect.is_usable());
        assert!(rect.contains(10, 20));
        assert!(!rect.contains(110, 20));
        assert!(rect.intersects(PixelRect::from_edges(50, 50, 200, 200)));
        assert!(!rect.intersects(PixelRect::from_edges(110, 20, 200, 70)));
        assert_eq!(
            rect.intersect(PixelRect::from_edges(50, 50, 200, 200)),
            PixelRect::from_edges(50, 50, 110, 70)
        );
        assert_eq!(
            rect.translated(5, -5),
            PixelRect::from_edges(15, 15, 115, 65)
        );

        let sentinel = PixelRect::from_edges(-32000, -32000, -31840, -31960);
        assert!(!sentinel.is_usable());
        assert!(PixelRect::from_edges(0, 0, 0, 10).is_empty());
    }
}
