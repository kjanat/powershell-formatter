[Flags()]
enum Bits : byte {
    None = 0
    Read = 1
    Write = 2
    Both = 1 -bor 2
    Extra
}
enum KeywordNames { Hidden; Static; Default }
