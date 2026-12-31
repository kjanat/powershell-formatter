// Preserve left/right order and include value-sensitive alternatives for
// strings and numbers. These expressions are deliberately small and pure.
pub const OPERANDS: &[(&str, &str)] = &[
    ("Null", "$null"),
    ("Boolean", "$true"),
    ("SByte", "1y"),
    ("Byte", "1uy"),
    ("Int16", "1s"),
    ("UInt16", "1us"),
    ("Int32", "2"),
    ("Negative", "(-1)"),
    ("Zero", "0"),
    ("UInt32", "2u"),
    ("Int64", "2L"),
    ("UInt64", "2ul"),
    ("Single", "[single]1.5"),
    ("Double", "1.5"),
    ("Decimal", "1.5d"),
    ("Char", "[char]'A'"),
    ("Text", "'a'"),
    ("Digits", "'2'"),
    ("Array", "(1,2)"),
    ("Hashtable", "@{a=1}"),
    ("Ordered", "[ordered]@{a=1}"),
];
pub const BINARY: &[&str] = &[
    "+", "-", "*", "/", "%", "..", "-eq", "-ne", "-lt", "-le", "-gt", "-ge", "-ceq", "-cne",
    "-clt", "-cle", "-cgt", "-cge",
];
pub const UNARY: &[&str] = &["+", "-", "!", "-not"];
