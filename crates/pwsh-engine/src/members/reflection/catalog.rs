//! The pinned metadata stream interns each member once. Type records hold
//! ordered references, retaining the CLR order for inherited members.
use super::*;
use std::collections::BTreeMap;
use std::sync::LazyLock;

pub(super) struct Member {
    pub kind: i32,
    pub token: i32,
    pub name: &'static str,
    pub declaring: &'static str,
    pub mask: i32,
    pub text: &'static str,
    pub result: &'static str,
    pub parameters: &'static str,
    pub generic: i32,
    pub class: &'static str,
    pub names: &'static str,
    pub required: usize,
    pub variadic: bool,
    pub attributes: i32,
}

pub(super) struct GenericParameter {
    pub name: &'static str,
    pub token: i32,
    pub flags: i32,
    pub text: &'static str,
    pub constraints: &'static str,
}

pub(super) struct Type {
    pub instances: [&'static str; 2],
    pub parameters: Vec<GenericParameter>,
    pub name: &'static str,
    pub base: &'static str,
    pub assembly: &'static str,
    pub module: &'static str,
    pub guid: &'static str,
    pub token: i32,
    pub attributes: i32,
    pub attr_text: &'static str,
    flags: u64,
    pub declaring: &'static str,
    pub interfaces: &'static str,
    pub definition: &'static str,
    pub arguments: &'static str,
    pub layout: [&'static str; 4],
    pub annotations: Vec<(&'static str, &'static str)>,
    pub underlying: Option<&'static str>,
    pub variants: Vec<(&'static str, i32)>,
    pub mappings: BTreeMap<&'static str, [&'static str; 2]>,
    members: Vec<usize>,
}

impl Type {
    pub fn flag(&self, name: &str) -> Option<bool> {
        Some(self.flags & DATA.flags.get(name)? != 0)
    }
    pub fn members(&self) -> impl Iterator<Item = &'static Member> + '_ {
        self.members.iter().map(|&i| &DATA.members[i])
    }
    pub fn member(&self, token: i32) -> Option<&'static Member> {
        self.members().find(|m| m.token == token)
    }
}

struct Data {
    types: BTreeMap<&'static str, Type>,
    members: Vec<Member>,
    flags: BTreeMap<String, u64>,
}
static DATA: LazyLock<Data> = LazyLock::new(|| {
    let mut tab = Data {
        types: BTreeMap::new(),
        members: Vec::new(),
        flags: BTreeMap::new(),
    };
    let mut current = None;
    let mut pool = Vec::new();
    for line in include_str!("types.tsv").lines() {
        if let Some(text) = line.strip_prefix("S\t") {
            pool.push(text);
            continue;
        }
        let mut row = line.split('\t').map(|s| match s.strip_prefix('#') {
            Some("-") => "",
            Some(id) => pool[id.parse::<usize>().unwrap()],
            None => s,
        });
        let mut next = || row.next().unwrap();
        match next() {
            "F" => {
                tab.flags = row
                    .rev()
                    .enumerate()
                    .map(|(i, f)| (f.to_ascii_uppercase(), 1u64 << i))
                    .collect()
            }
            "T" => {
                current = Some(Type {
                    instances: [""; 2],
                    parameters: Vec::new(),
                    name: next(),
                    base: next(),
                    assembly: next(),
                    module: next(),
                    guid: next(),
                    token: next().parse().unwrap(),
                    attributes: next().parse().unwrap(),
                    attr_text: next(),
                    flags: next().parse().unwrap(),
                    declaring: next(),
                    interfaces: next(),
                    definition: next(),
                    arguments: next(),
                    layout: std::array::from_fn(|_| next()),
                    annotations: Vec::new(),
                    variants: Vec::new(),
                    underlying: None,
                    members: Vec::new(),
                    mappings: BTreeMap::new(),
                })
            }
            "M" => tab.members.push(Member {
                kind: next().parse().unwrap(),
                token: next().parse().unwrap(),
                name: next(),
                declaring: next(),
                mask: next().parse().unwrap(),
                text: next(),
                result: next(),
                parameters: next(),
                generic: next().parse().unwrap(),
                class: next(),
                names: next(),
                required: next().parse().unwrap(),
                variadic: next() == "1",
                attributes: next().parse().unwrap(),
            }),
            "P" => current.as_mut().unwrap().parameters.push(GenericParameter {
                name: next(),
                token: next().parse().unwrap(),
                flags: next().parse().unwrap(),
                text: next(),
                constraints: next(),
            }),
            "B" => {
                let index: usize = next().parse().unwrap();
                current.as_mut().unwrap().instances[index] = next();
            }
            "E" => {
                let t = current.as_mut().unwrap();
                t.underlying = Some(next());
                t.variants = parts(next())
                    .zip(parts(next()).map(|n| n.parse().unwrap()))
                    .collect();
            }
            "I" => {
                current
                    .as_mut()
                    .unwrap()
                    .mappings
                    .insert(next(), [next(), next()]);
            }
            "A" => current.as_mut().unwrap().annotations.push((next(), next())),
            "R" => {
                let mut t = current.take().unwrap();
                t.members = next()
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(|n| n.parse().unwrap())
                    .collect();
                tab.types.insert(t.name, t);
            }
            _ => unreachable!("unknown generated metadata row"),
        }
    }
    tab
});

pub(super) fn lookup(name: &str) -> Option<&'static Type> {
    DATA.types.get(name)
}
pub(super) fn is_flag(name: &str) -> bool {
    DATA.flags.contains_key(name)
}
pub(super) fn find(name: &str) -> Option<&'static Type> {
    let name = name
        .get(..7)
        .filter(|s| s.eq_ignore_ascii_case("System."))
        .map_or(name, |_| &name[7..]);
    DATA.types.values().find(|ty| {
        ty.name
            .strip_prefix("System.")
            .unwrap_or(ty.name)
            .eq_ignore_ascii_case(name)
    })
}
