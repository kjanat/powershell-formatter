//! Exact lexical operators for the grammar. The formatter keeps its coarser
//! categories and the token span always retains the original spelling.

use crate::token::OperatorKind;
use crate::token::TokenKind;

/// Characters PowerShell accepts as a dash (operator/parameter leader).
pub(crate) fn is_dash(c: char) -> bool {
    matches!(c, '-' | '\u{2013}' | '\u{2014}' | '\u{2015}')
}

// Declare each name once. SyntaxToken in pwsh-ast stores the PowerShell
// TokenKind name, which need not be the spelling used in the script.
macro_rules! operators {
    ($($name:ident),+ $(,)?) => {
        /// Operator as reported by PowerShell's tokenizer. The grammar decides
        /// prefix vs postfix and unary vs binary from the surrounding syntax.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum Operator { $($name),+ }

        impl Operator {
            /// Every operator kind recognized by the scanner, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$name),+];

            /// The canonical PowerShell TokenKind name, e.g. `Ieq` for both
            /// `-eq` and `-ieq`. Use the token span for the original text.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self { $(Self::$name => stringify!($name)),+ }
            }
        }
    };
}

operators! {
    AndAnd, OrOr, Ampersand, Pipe, Comma, MinusMinus, PlusPlus, DotDot, ColonColon, Dot,
    Exclaim, Multiply, Divide, Rem, Plus, Minus, Equals, PlusEquals, MinusEquals, MultiplyEquals,
    DivideEquals, RemainderEquals, Redirection, RedirectInStd, Format, Not, Bnot, And, Or, Xor,
    Band, Bor, Bxor, Join, Ieq, Ine, Ige, Igt, Ilt, Ile, Ilike, Inotlike, Imatch, Inotmatch,
    Ireplace, Icontains, Inotcontains, Iin, Inotin, Isplit, Ceq, Cne, Cge, Cgt, Clt, Cle, Clike,
    Cnotlike, Cmatch, Cnotmatch, Creplace, Ccontains, Cnotcontains, Cin, Cnotin, Csplit, Is,
    IsNot, As, Shl, Shr, Colon, QuestionMark, QuestionQuestionEquals, QuestionQuestion, QuestionDot,
    QuestionLBracket,
}

impl Operator {
    /// Formatter category of a recognized dash word. The grammar also
    /// permits unary `-split` and `-join` in operand position.
    pub(crate) fn word_kind(self) -> OperatorKind {
        match self {
            Self::Not | Self::Bnot => OperatorKind::UnaryWord,
            _ => OperatorKind::ComparisonWord,
        }
    }
}

/// Shared lookup for the scanner and the grammar, excluding the leading dash.
/// Only comparison, replacement and split operators accept a case prefix.
pub(crate) fn dash_word(word: &str) -> Option<Operator> {
    use Operator::*;

    let mut buf = [0; b"cnotcontains".len()];
    let lower = buf.get_mut(..word.len())?;
    lower.copy_from_slice(word.as_bytes());
    lower.make_ascii_lowercase();
    Some(match &*lower {
        b"eq" | b"ieq" => Ieq,
        b"ne" | b"ine" => Ine,
        b"ge" | b"ige" => Ige,
        b"gt" | b"igt" => Igt,
        b"lt" | b"ilt" => Ilt,
        b"le" | b"ile" => Ile,
        b"like" | b"ilike" => Ilike,
        b"notlike" | b"inotlike" => Inotlike,
        b"match" | b"imatch" => Imatch,
        b"notmatch" | b"inotmatch" => Inotmatch,
        b"replace" | b"ireplace" => Ireplace,
        b"contains" | b"icontains" => Icontains,
        b"notcontains" | b"inotcontains" => Inotcontains,
        b"in" | b"iin" => Iin,
        b"notin" | b"inotin" => Inotin,
        b"split" | b"isplit" => Isplit,
        b"ceq" => Ceq,
        b"cne" => Cne,
        b"cge" => Cge,
        b"cgt" => Cgt,
        b"clt" => Clt,
        b"cle" => Cle,
        b"clike" => Clike,
        b"cnotlike" => Cnotlike,
        b"cmatch" => Cmatch,
        b"cnotmatch" => Cnotmatch,
        b"creplace" => Creplace,
        b"ccontains" => Ccontains,
        b"cnotcontains" => Cnotcontains,
        b"cin" => Cin,
        b"cnotin" => Cnotin,
        b"csplit" => Csplit,
        b"f" => Format,
        b"not" => Not,
        b"bnot" => Bnot,
        b"and" => And,
        b"or" => Or,
        b"xor" => Xor,
        b"band" => Band,
        b"bor" => Bor,
        b"bxor" => Bxor,
        b"join" => Join,
        b"is" => Is,
        b"isnot" => IsNot,
        b"as" => As,
        b"shl" => Shl,
        b"shr" => Shr,
        _ => return None,
    })
}

/// Refine only tokens the scanner recognized as operators. A bare argument,
/// parameter or alias can have exactly the same spelling. PowerShell emits
/// `--%` as a generic command argument, so it has no lexical operator kind.
pub(crate) fn classify(kind: TokenKind, text: &str) -> Option<Operator> {
    use Operator::*;

    Some(match kind {
        TokenKind::Comma => Comma,
        TokenKind::Pipe => Pipe,
        TokenKind::AndAnd => AndAnd,
        TokenKind::OrOr => OrOr,
        TokenKind::Operator(OperatorKind::Redirection) => {
            if text == "<" {
                RedirectInStd
            } else {
                Redirection
            }
        }
        TokenKind::Operator(OperatorKind::StopParsing) => return None,
        TokenKind::Operator(_) => match text {
            "&" => Ampersand,
            "," => Comma,
            "++" => PlusPlus,
            ".." => DotDot,
            "::" => ColonColon,
            "." => Dot,
            "!" => Exclaim,
            "*" => Multiply,
            "/" => Divide,
            "%" => Rem,
            "+" => Plus,
            "=" => Equals,
            "+=" => PlusEquals,
            "*=" => MultiplyEquals,
            "/=" => DivideEquals,
            "%=" => RemainderEquals,
            ":" => Colon,
            "?" => QuestionMark,
            "??=" => QuestionQuestionEquals,
            "??" => QuestionQuestion,
            "?." => QuestionDot,
            "?[" => QuestionLBracket,
            _ => match text.strip_prefix(is_dash)? {
                "" => Minus,
                "=" => MinusEquals,
                rest if rest.strip_prefix(is_dash) == Some("") => MinusMinus,
                word => return dash_word(word),
            },
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn operators(source: &str) -> Vec<(&str, &'static str)> {
        crate::tokenize(source)
            .tokens
            .iter()
            .filter_map(|token| {
                let spelling = token.text(source);
                Some((spelling, classify(token.kind, spelling)?.name()))
            })
            .collect()
    }

    #[test]
    fn dash_words_keep_spelling_and_match_powershell_kinds() {
        assert_eq!(
            operators("$a -Eq $b -and $c –iEQ $d -or $e —cNoTcOnTaInS $f"),
            [
                ("-Eq", "Ieq"),
                ("-and", "And"),
                ("–iEQ", "Ieq"),
                ("-or", "Or"),
                ("—cNoTcOnTaInS", "Cnotcontains"),
            ]
        );
        assert_eq!(dash_word("iin"), Some(Operator::Iin));
        assert_eq!(dash_word("In"), Some(Operator::Iin));
        assert_eq!(dash_word("isNOT"), Some(Operator::IsNot));
        assert_eq!(dash_word("cSplit"), Some(Operator::Csplit));
        for word in ["cjoin", "ijoin", "iis", "iand", "cnotcontainsX", "éq"] {
            assert_eq!(dash_word(word), None, "{word}");
        }
    }

    #[test]
    fn exact_operators_include_unicode_dashes_and_redirections() {
        assert_eq!(
            operators("$i ―= 2 + 3 * 4; $i–-; $x ??= 1..5 | cmd 2>&1 >> log"),
            [
                ("―=", "MinusEquals"),
                ("+", "Plus"),
                ("*", "Multiply"),
                ("–-", "MinusMinus"),
                ("??=", "QuestionQuestionEquals"),
                ("..", "DotDot"),
                ("|", "Pipe"),
                ("2>&1", "Redirection"),
                (">>", "Redirection"),
            ]
        );
        assert_eq!(operators("cmd < file"), [("<", "RedirectInStd")]);
    }

    #[test]
    fn command_arguments_and_aliases_are_not_operators() {
        assert!(operators("echo -eq 2+2 --% -not +").is_empty());
        assert_eq!(
            operators("1 | ? { $_ -gt 0 } | % { $_ }"),
            [("|", "Pipe"), ("-gt", "Igt"), ("|", "Pipe")]
        );
    }
}
