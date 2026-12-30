//! Safe facade for the versioned ICU C ABI used on Unix and Windows. Loading a single
//! pair of libraries for the process keeps existing comparer keys stable.
pub mod locale;
#[cfg(any(unix, windows))]
mod native;
#[cfg(windows)]
pub mod nls;
#[cfg(any(unix, windows))]
mod rules;
#[cfg(windows)]
pub mod windows_zone;
#[cfg(any(unix, windows))]
pub use native::*;

#[cfg(not(any(unix, windows)))]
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
#[cfg(not(any(unix, windows)))]
pub use fallback::*;

/// Pairs whose width can be ignored independently of case, kana and
/// other tertiary differences, shared by the native and portable backends.
pub fn width_pairs() -> impl Iterator<Item = (u16, u16)> {
    let latin = (0x21..=0x7e)
        .filter(|c| *c != 0x5c)
        .map(|c| (c, c + 0xfee0));
    let currency = "¢£¬¯¦¥₩".encode_utf16().zip(0xffe0..);
    let kana = "。「」、・ヲァィゥェォャュョッアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン"
        .encode_utf16().zip((0xff61..=0xff9d).filter(|c| *c != 0xff70));
    let hangul = std::iter::once(0x3164).chain(0x3131..=0x3163).zip(
        (0xffa0..=0xffbe)
            .chain(0xffc2..=0xffc7)
            .chain(0xffca..=0xffcf)
            .chain(0xffd2..=0xffd7)
            .chain(0xffda..=0xffdc),
    );
    latin.chain(currency).chain(kana).chain(hangul)
}
