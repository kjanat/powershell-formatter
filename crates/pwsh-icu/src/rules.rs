//! ICU tailoring for System.Globalization.CompareOptions, following the
//! behavior of dotnet/runtime's System.Globalization.Native/pal_collation.c.
//! Width and kana differences normally share the tertiary level with case.
//! Adjust those pairs alone when their requested sensitivity differs.
use crate::Options;
use crate::Strength;

fn relation(out: &mut Vec<u16>, left: u16, right: u16, equal: bool) {
    out.push(b'&' as u16);
    if left < 128 && (left as u8).is_ascii_punctuation() {
        out.push(b'\\' as u16);
    }
    out.extend([left, if equal { b'=' } else { b'<' } as u16, right]);
}

pub(crate) fn tailoring(options: &Options) -> Vec<u16> {
    let reduced = options.strength != Strength::Tertiary;
    let mut rules = Vec::new();
    if options.ignore_kana != reduced {
        for hiragana in (0x3041..=0x3096).chain(0x309d..=0x309e) {
            // Voiced pairs already follow their bases through canonical decomposition.
            if !options.ignore_kana
                && "がぎぐげござじずぜぞだぢづでどばびぶべぼぱぴぷぺぽゔゞ"
                    .encode_utf16()
                    .any(|c| c == hiragana)
            {
                continue;
            }
            relation(&mut rules, hiragana, hiragana + 0x60, options.ignore_kana);
        }
    }
    if options.ignore_width != reduced {
        for (left, right) in crate::width_pairs() {
            if options.ignore_symbols
                && !options.ignore_width
                && (matches!(right, 0xff61..=0xff65 | 0xffe0..=0xffe6)
                    || (left < 128 && (left as u8).is_ascii_punctuation()))
            {
                continue;
            }
            relation(&mut rules, left, right, options.ignore_width);
        }
        if reduced && !options.case_level {
            for upper in 0xff21..=0xff3a {
                relation(&mut rules, upper + 32, upper, true);
            }
        }
    }
    if !rules.is_empty() {
        rules.extend("&a=a".encode_utf16());
    }
    rules
}
