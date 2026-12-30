//! Compile the pinned PowerShell reflection metadata into immutable tables.
//! Ordered membership drives enumeration. Separate stable indexes support
//! exact queries without changing the ordering of equal names or tokens.
mod reflection_rows;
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
    println!("cargo:rerun-if-changed=reflection_rows.rs");
    let mut types = BTreeMap::new();
    let mut dependencies = BTreeMap::new();
    let mut dependency = None;
    let mut flags = Vec::new();
    let mut keys = Vec::new();
    let mut current = None;
    out.push_str("static MEMBERS: &[Member] = &[\n");
    for (line_number, row) in reflection_rows::rows(&text) {
        // Generic definitions used only by member signatures still own
        // parameters, constraints and variance. Their metadata follows the
        // member tables in the same order used by the runtime TypeId index.
        if row[0] == "G" {
            break;
        }
        if row[0] == "D" {
            dependency = Some((row[1], row[3]));
        }
        let int = |i: usize| row[i].parse::<i32>().unwrap();
        match row.as_slice() {
            ["F", rest @ ..] => {
                assert!(flags.is_empty() && rest.len() <= 64);
                flags.extend_from_slice(rest);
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
                "T" | "D",
                name,
                base,
                _,
                _,
                guid,
                _,
                _,
                attr_text,
                _,
                declaring,
                interfaces,
                definition,
                arguments,
                layout @ ..,
            ] if layout.len() == 4 + usize::from(dependency.is_some()) => {
                let layout = &layout[..4];
                let token = int(6);
                let attributes = int(7);
                assert!(current.is_none());
                current = Some(TypeBuilder {
                    name,
                    header: format!(
                        "base:{base:?},guid:{guid:?},token:{token},attributes:TypeAttributes::from_bits({attributes}).expect(\"invalid type flags\"),#[cfg(test)]attr_text:{attr_text:?},declaring:{declaring:?},interfaces:{interfaces:?},definition:{definition:?},arguments:{arguments:?},layout:{layout:?},"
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
                if let Some(key) = dependency.take() {
                    let mut t = t;
                    assert!(list.is_empty());
                    t.instances = [Some(""), Some("")];
                    let info = (!t.parameters.is_empty()).then(|| t.finish(list, &keys));
                    assert!(dependencies.insert(key, info).is_none());
                } else {
                    assert!(types.insert(t.name, t.finish(list, &keys)).is_none());
                }
            }
            _ => panic!("invalid reflection row {}: {}", line_number, row[0]),
        }
    }
    assert!(current.is_none() && !types.is_empty() && !flags.is_empty());
    out.push_str("];\nstatic TYPES: &[Type] = &[\n");
    for (i, ty) in types.values().enumerate() {
        write!(out, "Type{{id:TypeId::ALL[{i}],name:TypeId::ALL[{i}].encoded_name(),assembly:TypeId::ALL[{i}].assembly().name(),").unwrap();
        out.push_str(ty);
    }
    out.push_str("];\nconst _: () = assert!(TYPES.len() == TypeId::MEMBER_COUNT);\n");
    out.push_str("static EXTRA_DEFINITIONS:&[Type]=&[\n");
    for (offset, definition) in dependencies.into_values().enumerate() {
        if let Some(ty) = definition {
            let i = types.len() + offset;
            write!(out,"Type{{id:TypeId::ALL[{i}],name:TypeId::ALL[{i}].encoded_name(),assembly:TypeId::ALL[{i}].assembly().name(),").unwrap();
            out.push_str(&ty);
        }
    }
    out.push_str("];\n");
    out.push_str("pub(super) fn flag_bit(property:Property)->Option<TypeFlags>{match property{\n");
    for key in flags {
        assert!(key.chars().all(|c| c.is_ascii_alphanumeric()));
        writeln!(
            out,
            "Property::{key}=>Some(TypeFlags::{}),",
            reflection_rows::flag_name(key)
        )
        .unwrap();
    }
    out.push_str("_=>None,}}\n");
    std::fs::write(
        PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("reflection.rs"),
        out,
    )
    .unwrap();
}
