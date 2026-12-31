//! Temporary UTF-16 views. Borrow raw CLR strings (including unpaired
//! surrogates), encode short inputs inline, and reuse larger buffers.
use pwsh_runtime::ClrString;
use pwsh_runtime::Value;
use smallvec::SmallVec;
use std::cell::RefCell;
use std::ops::Deref;
use std::ops::DerefMut;
use std::rc::Rc;

type Units = SmallVec<u16, 16>;

// A folded search can hold both operands, their folded forms and the
// result concurrently. Cap retention independently of input size.
const SLOTS: usize = 5;
const MAX_CAPACITY: usize = 32 * 1024;
thread_local! {
    static FREE: RefCell<SmallVec<Vec<u16>, SLOTS>> = RefCell::default();
}

/// Checkout never holds the pool borrow across execution or callbacks.
#[derive(Default)]
pub(crate) struct Buffer(Units);

impl Buffer {
    pub(crate) fn with_capacity(size: usize) -> Self {
        if size > Units::inline_size()
            && size <= MAX_CAPACITY
            && let Some(buffer) = FREE
                .try_with(|pool| {
                    let mut pool = pool.borrow_mut();
                    let index = pool
                        .iter()
                        .position(|b| b.capacity() >= size)
                        .or_else(|| pool.len().checked_sub(1))?;
                    Some(pool.swap_remove(index))
                })
                .ok()
                .flatten()
        {
            let mut units = Units::from(buffer);
            units.reserve(size);
            return Self(units);
        }
        Self(Units::with_capacity(size))
    }

    pub(crate) fn extend_from_slice(&mut self, units: &[u16]) {
        self.0.extend_from_slice_copy(units);
    }

    fn encode(text: &str) -> Self {
        let mut result = Self::with_capacity(text.len());
        result.extend(text.encode_utf16());
        result
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        if self.0.spilled() && self.0.capacity() <= MAX_CAPACITY {
            let _ = FREE.try_with(|pool| {
                let mut pool = pool.borrow_mut();
                if pool.len() < SLOTS {
                    self.0.clear();
                    pool.push(std::mem::take(&mut self.0).into_vec());
                }
            });
        }
    }
}

impl Deref for Buffer {
    type Target = Units;
    fn deref(&self) -> &Units {
        &self.0
    }
}
impl DerefMut for Buffer {
    fn deref_mut(&mut self) -> &mut Units {
        &mut self.0
    }
}

pub(crate) enum Utf16<'a> {
    Borrowed(&'a [u16]),
    Shared(Rc<[u16]>),
    Encoded(Buffer),
}

impl<'a> Utf16<'a> {
    pub(crate) fn encode(text: &str) -> Self {
        Self::Encoded(Buffer::encode(text))
    }

    pub(crate) fn unit(unit: u16) -> Self {
        Self::Encoded(Buffer(Units::from([unit])))
    }

    pub(crate) fn rune(c: char) -> Self {
        Self::Encoded(Buffer(Units::from(c.encode_utf16(&mut [0; 2]))))
    }

    pub(crate) fn string(value: &'a Value) -> Option<Self> {
        match value {
            Value::String(s) => Some(Self::encode(s)),
            Value::Utf16(s) => Some(Utf16::Borrowed(s)),
            _ => None,
        }
    }

    pub(crate) fn clr(value: &'a ClrString) -> Self {
        match value {
            ClrString::Text(s) => Self::encode(s),
            ClrString::Utf16(s) => Utf16::Borrowed(s),
            ClrString::Null => Self::Borrowed(&[]),
        }
    }
}

impl FromIterator<u16> for Utf16<'_> {
    fn from_iter<I: IntoIterator<Item = u16>>(items: I) -> Self {
        let iter = items.into_iter();
        let mut units = Buffer::with_capacity(iter.size_hint().0);
        units.extend(iter);
        Self::Encoded(units)
    }
}

impl Deref for Utf16<'_> {
    type Target = [u16];
    fn deref(&self) -> &[u16] {
        match self {
            Self::Encoded(units) => units,
            Self::Borrowed(units) => units,
            Self::Shared(units) => units,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_strings_are_borrowed_and_short_text_stays_inline() {
        let raw = Rc::from([0xd800u16, 0, 0xdc00]);
        let value = Value::Utf16(Rc::clone(&raw));
        let view = Utf16::string(&value).unwrap();
        assert_eq!(view.as_ptr(), raw.as_ptr());
        assert_eq!(&*view, &[0xd800, 0, 0xdc00]);
        let short = Buffer::encode("x💡");
        assert!(!short.spilled());
        assert_eq!(&short[..], &[120, 0xd83d, 0xdca1]);
    }

    #[test]
    fn spilling_preserves_utf16_across_the_inline_boundary() {
        let mut units = Buffer::default();
        units.extend_from_slice(&[65; 15]);
        units.extend_from_slice(&Utf16::unit(0xd800));
        assert!(!units.spilled());
        units.extend_from_slice(&Utf16::rune('💡'));
        assert!(units.spilled());
        assert_eq!(&units[..15], &[65; 15]);
        assert_eq!(&units[15..], &[0xd800, 0xd83d, 0xdca1]);
    }

    #[test]
    fn nested_encodings_reuse_only_released_storage_and_bound_retention() {
        FREE.with_borrow_mut(|p| p.clear());
        let left = Utf16::encode(&"a".repeat(128));
        let right = Utf16::encode(&"b".repeat(128));
        assert_ne!(left.as_ptr(), right.as_ptr());
        let first = left.as_ptr();
        drop(left);
        let next = Utf16::encode(&"c".repeat(32));
        assert_eq!(next.as_ptr(), first);
        assert_eq!(&*next, &[99; 32]);
        assert_eq!(&*right, &[98; 128]);
        drop((right, next));
        drop(Buffer::with_capacity(MAX_CAPACITY + 1));
        let group: Vec<_> = (0..SLOTS + 2).map(|_| Buffer::with_capacity(128)).collect();
        drop(group);
        FREE.with_borrow(|pool| {
            assert_eq!(pool.len(), SLOTS);
            assert!(
                pool.iter()
                    .all(|b| b.is_empty() && b.capacity() <= MAX_CAPACITY)
            );
        });
    }
}
