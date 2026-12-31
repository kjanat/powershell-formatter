//! The pinned metadata stream interns each member once. Type records hold
//! ordered references, retaining the CLR order for inherited members.

use crate::members::Property;
use pwsh_runtime::TypeFlags;
use pwsh_runtime::TypeId;
use pwsh_runtime::enums::GenericParameterAttributes;
use pwsh_runtime::enums::TypeAttributes;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Adapter {
    Concat,
    Join,
    IsNullOrEmpty,
    IsNullOrWhiteSpace,
    CompareOrdinal,
    Compare,
    Equals,
    Min,
    Max,
    Abs,
    Parse,
    InvokeMember,
    TrueString,
    FalseString,
    MinValue,
    Getter(&'static str),
    Other,
}

pub(super) struct Member {
    pub adapter: Adapter,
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
    pub flags: GenericParameterAttributes,
    #[cfg(test)]
    pub text: &'static str,
    pub constraints: &'static str,
}

pub(super) struct Type {
    pub instances: [&'static str; 2],
    pub parameters: &'static [GenericParameter],
    pub name: &'static str,
    pub base: &'static str,
    pub assembly: &'static str,
    pub guid: &'static str,
    pub token: i32,
    pub attributes: TypeAttributes,
    #[cfg(test)]
    pub attr_text: &'static str,
    pub id: TypeId,
    pub declaring: &'static str,
    pub interfaces: &'static str,
    pub definition: &'static str,
    pub arguments: &'static str,
    pub layout: [&'static str; 4],
    pub annotations: &'static [(&'static str, &'static str)],
    pub underlying: Option<&'static str>,
    pub variants: &'static [(&'static str, i32)],
    mappings: &'static [(&'static str, [&'static str; 2])],
    members: &'static [usize],
    by_token: &'static [usize],
    by_name: &'static [usize],
}

include!(concat!(env!("OUT_DIR"), "/reflection.rs"));

fn indexed<T: Copy>(items: &[(&str, T)], key: &str) -> Option<T> {
    items
        .binary_search_by_key(&key, |&(name, _)| name)
        .ok()
        .map(|i| items[i].1)
}

fn range(indices: &[usize], compare: impl Fn(&Member) -> std::cmp::Ordering) -> &[usize] {
    let start = indices.partition_point(|&i| compare(&MEMBERS[i]).is_lt());
    let rest = &indices[start..];
    &rest[..rest.partition_point(|&i| compare(&MEMBERS[i]).is_eq())]
}

fn folded(name: &str) -> impl Iterator<Item = u8> + '_ {
    name.bytes().map(|b| b.to_ascii_lowercase())
}

impl Type {
    pub fn flag(&self, bit: TypeFlags) -> bool {
        self.id.flags().contains(bit)
    }
    pub fn members(&self) -> impl Iterator<Item = &'static Member> + '_ {
        self.members.iter().map(|&i| &MEMBERS[i])
    }
    /// Return an ordered superset for case-sensitive lookups. The final
    /// comparison still applies BindingFlags.IgnoreCase and wildcard rules.
    pub fn candidates(&self, name: Option<&str>) -> impl Iterator<Item = &'static Member> + '_ {
        let indices = match name {
            Some(name) => range(self.by_name, |m| folded(m.name).cmp(folded(name))),
            None => self.members,
        };
        indices.iter().map(|&i| &MEMBERS[i])
    }
    pub fn by_token(&self, token: i32) -> impl Iterator<Item = &'static Member> + '_ {
        range(self.by_token, |m| m.token.cmp(&token))
            .iter()
            .map(|&i| &MEMBERS[i])
    }
    pub fn member(&self, token: i32) -> Option<&'static Member> {
        self.by_token(token).next()
    }
    pub fn mapping(&self, interface: &str) -> Option<[&'static str; 2]> {
        indexed(self.mappings, interface)
    }
}
pub(super) fn by_id(id: TypeId) -> Option<&'static Type> {
    TYPES.get(id.index())
}

pub(super) fn lookup(name: &str) -> Option<&'static Type> {
    by_id(TypeId::lookup(name)?)
}

pub(super) fn find(name: &str) -> Option<&'static Type> {
    by_id(TypeId::find(name)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_enums_match_the_pinned_reflection_surface() {
        use pwsh_runtime::enums::EnumKind;
        use pwsh_runtime::enums::EnumValue;
        for ty in TYPES {
            assert_eq!(
                EnumValue::from(ty.attributes).to_string(),
                ty.attr_text,
                "{}",
                ty.name
            );
            for param in ty.parameters {
                assert_eq!(
                    EnumValue::from(param.flags).to_string(),
                    param.text,
                    "{}.{}",
                    ty.name,
                    param.name
                );
            }
            for &(label, bits) in ty.variants {
                let kind = EnumKind::resolve(ty.name).unwrap();
                let value = kind.parse(label).unwrap();
                assert_eq!(value.bits(), bits, "{}.{label}", ty.name);
                assert_eq!(kind.from_bits(bits), Ok(value));
                assert_eq!(value.type_name(), ty.name);
            }
        }
    }

    #[test]
    fn method_parameters_retain_constraints_on_plain_and_constructed_types() {
        let enum_type = lookup("System.Enum").unwrap();
        let method = enum_type
            .members()
            .find(|m| m.name == "GetValues" && m.generic == 1)
            .unwrap();
        let p = enum_type.id.method_parameters(method.token).unwrap()[0];
        assert_eq!(p.name, "TEnum");
        assert!(
            p.flags
                .contains(GenericParameterAttributes::NON_NULLABLE_VALUE)
        );
        assert!(
            p.flags
                .contains(GenericParameterAttributes::DEFAULT_CONSTRUCTOR)
        );
        assert!(p.constraints.contains(&"System.Enum"));
        assert!(p.constraints.contains(&"System.ValueType"));
        let list = lookup("System.Collections.Generic.List`1[[System.Int32@C]]").unwrap();
        let convert = list
            .members()
            .find(|m| m.name == "ConvertAll" && m.generic == 1)
            .unwrap();
        assert_eq!(list.id.method_parameter(convert.token, 0), Some("TOutput"));
        assert_eq!(
            list.id.method_parameter_flags(convert.token, 0),
            Some(GenericParameterAttributes::NONE)
        );
        assert_eq!(list.id.method_parameter_flags(convert.token, 1), None);
    }

    #[test]
    fn typed_lookup_preserves_member_owners_and_generic_definitions() {
        for &id in TypeId::ALL {
            if id.index() >= TypeId::MEMBER_COUNT {
                assert!(
                    !id.is_generic_definition(),
                    "missing table for {}",
                    id.name()
                );
                assert!(by_id(id).is_none());
                assert!(lookup(id.name()).is_none());
                continue;
            }
            let ty = by_id(id).unwrap();
            assert_eq!(ty.id, id);
            assert!(std::ptr::eq(lookup(id.name()).unwrap(), ty));
            assert_eq!(ty.definition, id.definition().map_or("", |d| d.name()));
            assert_eq!(ty.interfaces, id.interfaces().join("|"));
            assert_eq!(ty.arguments, id.arguments().join("|"));
            for method in ty.members().filter(|m| m.generic > 0) {
                let arity = method.generic as usize;
                assert_eq!(id.method_arity(method.token), Some(arity));
                let owner = TypeId::lookup(method.declaring).unwrap();
                assert_eq!(
                    owner.method_parameters(method.token),
                    id.method_parameters(method.token)
                );
                for (i, param) in id
                    .method_parameters(method.token)
                    .unwrap()
                    .iter()
                    .enumerate()
                {
                    assert_eq!(id.method_parameter(method.token, i), Some(param.name));
                    assert_eq!(
                        id.method_parameter_flags(method.token, i),
                        Some(param.flags)
                    );
                    assert!(method.text.contains(param.name));
                }
                assert_eq!(id.method_parameter(method.token, arity), None);
            }
        }
    }

    #[test]
    fn open_interface_maps_resolve_both_method_tables() {
        for t in TYPES
            .iter()
            .filter(|t| t.id.is_generic_definition() && !t.id.is_interface())
        {
            for template in t.id.interfaces() {
                let family = template.split('[').next().unwrap();
                let interface = lookup(template).or_else(|| lookup(family)).unwrap();
                let [source, target] = t
                    .mapping(template)
                    .unwrap_or_else(|| panic!("missing map {} -> {template}", t.name));
                let tokens = |text: &str| {
                    text.split(',')
                        .filter(|s| !s.is_empty())
                        .map(|s| s.parse::<i32>().unwrap())
                        .collect::<Vec<_>>()
                };
                let source = tokens(source);
                let target = tokens(target);
                assert_eq!(source.len(), target.len());
                for (from, to) in source.into_iter().zip(target) {
                    assert!(interface.member(from).is_some(), "{template} token {from}");
                    assert!(
                        t.member(to).or_else(|| interface.member(to)).is_some(),
                        "{} -> {template} token {to}",
                        t.name
                    );
                }
            }
        }
    }

    #[test]
    fn indexes_retain_every_overload_and_original_order() {
        for ty in TYPES {
            assert!(std::ptr::eq(lookup(ty.name).unwrap(), ty));
            assert!(std::ptr::eq(
                find(&ty.name.to_ascii_uppercase()).unwrap(),
                ty
            ));
            for m in ty.members() {
                let by_name = ty
                    .candidates(Some(&m.name.to_ascii_lowercase()))
                    .map(std::ptr::from_ref);
                let expected = ty
                    .members()
                    .filter(|n| m.name.eq_ignore_ascii_case(n.name))
                    .map(std::ptr::from_ref);
                assert!(by_name.eq(expected), "{}.{}", ty.name, m.name);
                let by_token = ty.by_token(m.token).map(std::ptr::from_ref);
                let expected = ty
                    .members()
                    .filter(|n| m.token == n.token)
                    .map(std::ptr::from_ref);
                assert!(by_token.eq(expected), "{} token {}", ty.name, m.token);
            }
        }
        assert!(find("unknown").is_none());
        assert_eq!(find("SySTem.stRING").unwrap().name, "System.String");
        assert_eq!(find("STRING").unwrap().name, "System.String");
    }
}
