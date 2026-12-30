//! Safe facade for the versioned ICU C ABI used on Linux. Loading a single
//! pair of libraries for the process keeps existing comparer keys stable.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod rules;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(not(target_os = "linux"))]
mod fallback {
    pub fn version() -> Option<[u8; 4]> {
        None
    }
    pub fn upper(_: char) -> Option<char> {
        None
    }
    pub fn lower(_: char) -> Option<char> {
        None
    }
    pub fn short_dates(_: &str) -> Option<[String; 3]> {
        None
    }
}
#[cfg(not(target_os = "linux"))]
pub use fallback::*;
