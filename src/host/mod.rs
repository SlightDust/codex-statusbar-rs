pub mod identity;
pub mod windows;

pub use identity::{
    PixelRect, ProcessIdentity, WindowFacts, explain_rejection, is_codex_desktop, select_host,
};
