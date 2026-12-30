//! Shared decoder for the pinned, interned reflection stream.
pub fn rows(text: &str) -> impl Iterator<Item = (usize, Vec<&str>)> {
    let mut pool = Vec::new();
    text.lines()
        .enumerate()
        .filter_map(move |(line_number, line)| {
            if let Some(s) = line.strip_prefix("S\t") {
                pool.push(s);
                return None;
            }
            let row = line
                .split('\t')
                .map(|s| match s.strip_prefix('#') {
                    Some("-") => "",
                    Some(id) => pool[id.parse::<usize>().unwrap()],
                    None => s,
                })
                .collect();
            Some((line_number + 1, row))
        })
}

/// Convert a CLR property to the matching TypeFlags constant.
pub fn flag_name(property: &str) -> String {
    let mut result = String::new();
    for (i, c) in property.char_indices() {
        if i > 0
            && c.is_ascii_uppercase()
            && (property.as_bytes()[i - 1].is_ascii_lowercase()
                || property
                    .as_bytes()
                    .get(i + 1)
                    .is_some_and(u8::is_ascii_lowercase))
        {
            result.push('_');
        }
        result.push(c.to_ascii_uppercase());
    }
    result
}
