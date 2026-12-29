use crate::LineIndex;
use crate::Position;
use crate::Span;

fn span() -> Span {
    let (start, end) = kani::any();
    kani::assume(start <= end);
    Span::new(start, end)
}

#[kani::proof]
fn span_arithmetic() {
    let a = span();
    let b = span();
    let p = kani::any();
    assert!(a.start + a.len() == a.end);
    assert!(a.is_empty() == (a.len() == 0));
    assert!(a.contains(p) == (p >= a.start && p - a.start < a.len()));
    let hull = a.join(&b);
    assert!(hull == b.join(&a));
    assert!(hull.start <= a.start && hull.start <= b.start);
    assert!(hull.start == a.start || hull.start == b.start);
    assert!(hull.end >= a.end && hull.end >= b.end);
    assert!(hull.end == a.end || hull.end == b.end);
    let common = a.contains(b.start) || b.contains(a.start) || (a == b && a.is_empty());
    assert!(a.overlaps(&b) == common);
}

#[kani::proof]
#[kani::unwind(6)]
fn utf8_slices() {
    let bytes: [u8; 4] = kani::any();
    let Ok(source) = std::str::from_utf8(&bytes) else {
        return;
    };
    let a = span();
    kani::assume(source.is_char_boundary(a.start));
    kani::assume(source.is_char_boundary(a.end));
    let slice = a.text(source);
    assert!(slice.len() == a.len());
    assert!(slice.as_bytes() == &bytes[a.start..a.end]);
    kani::cover!(source.chars().next().unwrap().len_utf16() == 2);
}

#[kani::proof]
#[kani::unwind(12)]
fn utf16_positions() {
    let source = "é🎉\r\n文";
    let index = LineIndex::new(source);
    let offset = kani::any();
    kani::assume(source.is_char_boundary(offset));
    let pos = index.position(source, offset);
    let (line, column) = match offset {
        0 => (1, 1),
        2 => (1, 2),
        6 => (1, 4),
        7 => (1, 5),
        8 => (2, 1),
        11 => (2, 2),
        _ => unreachable!(),
    };
    assert!(pos == Position { line, column });
    // Both CR and the interior of CRLF map back to the line end.
    assert!(index.offset(source, pos) == if offset == 7 { 6 } else { offset });
    let column = kani::any();
    let expected = match column {
        0 | 1 => 0,
        2 | 3 => 2,
        _ => 6,
    };
    assert!(index.offset(source, Position { line: 1, column }) == expected);
}

// The only counterexample to the inclusive rule is offset 1.
#[kani::proof]
#[kani::should_panic]
fn inclusive_end_is_wrong() {
    let p = usize::from(kani::any::<u8>());
    assert!(Span::new(0, 1).contains(p) == (p <= 1));
}
