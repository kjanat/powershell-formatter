//! Compile the pinned PowerShell reflection metadata into immutable tables.
//! Ordered membership drives enumeration. Separate stable indexes support
//! exact queries without changing the ordering of equal names or tokens.
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::PathBuf;

#[derive(Default)]
struct TypeBuilder<'a> {
    name: &'a str,
    header: String,
    parameters: String,
    annotations: Vec<(&'a str, &'a str)>,
    mappings: BTreeMap<&'a str, [&'a str; 2]>,
    instances: [Option<&'a str>; 2],
    underlying: Option<&'a str>,
    variants: Vec<(&'a str, i32)>,
}

impl TypeBuilder<'_> {
    fn finish(self, list: &str, keys: &[(i32, String)]) -> String {
        let members = list
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| s.parse::<usize>().unwrap())
            .collect::<Vec<_>>();
        assert!(members.iter().all(|&i| i < keys.len()));
        let mut by_token = members.clone();
        let mut by_name = members.clone();
        by_token.sort_by_key(|&i| keys[i].0);
        by_name.sort_by_key(|&i| &keys[i].1);
        let mut out = self.header;
        let maps = self.mappings.into_iter().collect::<Vec<_>>();
        let instances = self.instances.map(Option::unwrap);
        writeln!(out, "instances:{instances:?}, parameters:&[{}], annotations:&{:?}, underlying:{:?}, variants:&{:?}, mappings:&{maps:?}, members:&{members:?}, by_token:&{by_token:?}, by_name:&{by_name:?}}},",
            self.parameters,self.annotations,self.underlying,self.variants).unwrap();
        out
    }
}

// InvokeMember selects these adapters using the reflected member's metadata.
// Do that classification once when emitting the catalog.
fn adapter(name: &str) -> String {
    match name {
        "Concat" | "Join" | "IsNullOrEmpty" | "IsNullOrWhiteSpace" | "CompareOrdinal"
        | "Compare" | "Equals" | "Min" | "Max" | "Abs" | "Parse" | "InvokeMember"
        | "TrueString" | "FalseString" | "MinValue" => name.to_owned(),
        _ => match name.strip_prefix("get_") {
            Some(key) => format!("Getter({key:?})"),
            None => "Other".to_owned(),
        },
    }
}

fn main() {
    let source = "src/members/reflection/types.tsv";
    println!("cargo:rerun-if-changed={source}");
    let text = std::fs::read_to_string(source).unwrap();
    let mut out = String::new();
    let mut pool = Vec::new();
    let mut types = BTreeMap::new();
    let mut flags = BTreeMap::new();
    let mut keys = Vec::new();
    let mut current = None;
    out.push_str("static MEMBERS: &[Member] = &[\n");
    for (line_number, line) in text.lines().enumerate() {
        if let Some(s) = line.strip_prefix("S\t") {
            pool.push(s);
            continue;
        }
        let row = line
            .split('\t')
            .map(|s| match s.strip_prefix('#') {
                Some("-") => "",
                Some(id) => pool[id.parse::<usize>().unwrap()],
                None => s,
            })
            .collect::<Vec<_>>();
        let int = |i: usize| row[i].parse::<i32>().unwrap();
        match row.as_slice() {
            ["F", rest @ ..] => {
                assert!(flags.is_empty() && rest.len() <= 64);
                for (i, key) in rest.iter().rev().enumerate() {
                    assert!(flags.insert(*key, 1u64 << i).is_none());
                }
            }
            [
                "M",
                _,
                _,
                name,
                declaring,
                _,
                desc,
                result,
                params,
                _,
                class,
                names,
                required,
                variadic,
                _,
            ] => {
                let kind = int(1);
                let token = int(2);
                let mask = int(5);
                let generic = int(9);
                let attributes = int(14);
                let required = required.parse::<usize>().unwrap();
                let variadic = match *variadic {
                    "1" => true,
                    "0" => false,
                    _ => panic!("invalid variadic bit"),
                };
                keys.push((token, name.to_ascii_lowercase()));
                let adapter = adapter(name);
                writeln!(out,"Member{{kind:{kind}, token:{token}, name:{name:?}, adapter: Adapter::{adapter}, declaring:{declaring:?}, mask:{mask}, text:{desc:?}, result:{result:?}, parameters:{params:?}, generic:{generic}, class:{class:?}, names:{names:?}, required:{required}, variadic:{variadic}, attributes:{attributes}}},").unwrap();
            }
            [
                "T",
                name,
                base,
                assembly,
                module,
                guid,
                _,
                _,
                attr_text,
                bits,
                declaring,
                interfaces,
                definition,
                arguments,
                layout @ ..,
            ] if layout.len() == 4 => {
                let token = int(6);
                let attributes = int(7);
                let bits = bits.parse::<u64>().unwrap();
                assert!(current.is_none());
                current = Some(TypeBuilder {
                    name,
                    header: format!(
                        "Type{{name:{name:?},base:{base:?},assembly:{assembly:?},module:{module:?},guid:{guid:?},token:{token},attributes:TypeAttributes::from_bits({attributes}).expect(\"invalid type flags\"),#[cfg(test)]attr_text:{attr_text:?},flags:{bits},declaring:{declaring:?},interfaces:{interfaces:?},definition:{definition:?},arguments:{arguments:?},layout:{layout:?},"
                    ),
                    ..TypeBuilder::default()
                });
            }
            ["P", name, _, _, desc, constraints] => {
                let token = int(2);
                let bits = int(3);
                write!(current.as_mut().unwrap().parameters,"GenericParameter{{name:{name:?},token:{token},flags:GenericParameterAttributes::from_bits({bits}).expect(\"invalid parameter flags\"),#[cfg(test)]text:{desc:?},constraints:{constraints:?}}},").unwrap();
            }
            ["B", i, name] => assert!(
                current.as_mut().unwrap().instances[i.parse::<usize>().unwrap()]
                    .replace(name)
                    .is_none()
            ),
            ["E", ty, labels, values] => {
                let t = current.as_mut().unwrap();
                assert!(t.underlying.replace(ty).is_none());
                let mut values = values.split('|');
                for key in labels.split('|') {
                    assert!(!key.is_empty());
                    t.variants
                        .push((key, values.next().unwrap().parse().unwrap()));
                }
                assert!(values.next().is_none());
            }
            ["I", key, left, right] => assert!(
                current
                    .as_mut()
                    .unwrap()
                    .mappings
                    .insert(*key, [*left, *right])
                    .is_none()
            ),
            ["A", key, value] => current.as_mut().unwrap().annotations.push((*key, *value)),
            ["R", list] => {
                let t = current.take().unwrap();
                assert!(types.insert(t.name, t.finish(list, &keys)).is_none());
            }
            _ => panic!("invalid reflection row {}: {}", line_number + 1, row[0]),
        }
    }
    assert!(current.is_none() && !types.is_empty() && !flags.is_empty());
    out.push_str("];\nstatic TYPES: &[Type] = &[\n");
    let mut aliases = BTreeMap::new();
    for (i, (name, ty)) in types.iter().enumerate() {
        out.push_str(ty);
        let alias = name
            .strip_prefix("System.")
            .unwrap_or(name)
            .to_ascii_lowercase();
        assert!(aliases.insert(alias, i).is_none());
    }
    writeln!(
        out,
        "];\nstatic ALIASES:&[(&str,usize)]=&{:?};",
        aliases.into_iter().collect::<Vec<_>>()
    )
    .unwrap();
    out.push_str("pub(super) fn flag_bit(property:Property)->Option<u64>{match property{\n");
    for (key, bit) in flags {
        assert!(key.chars().all(|c| c.is_ascii_alphanumeric()));
        writeln!(out, "Property::{key}=>Some({bit}),").unwrap();
    }
    out.push_str("_=>None,}}\n");
    std::fs::write(
        PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("reflection.rs"),
        out,
    )
    .unwrap();
}
