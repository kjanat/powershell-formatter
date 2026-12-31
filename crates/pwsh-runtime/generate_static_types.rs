//! Emit static witnesses from the same rows and identifiers as dynamic binding.
use super::CatalogType;
use super::generate_constraints::Witness;
use super::generate_constraints::implementations;
use super::generate_constraints::requirements;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

const REFERENCE: u32 = 4;

type Names<'a> = BTreeMap<&'a str, String>;

fn identifier(name: &str) -> String {
    name.rsplit('.')
        .next()
        .unwrap()
        .split('+')
        .flat_map(|part| part.split('`').next().unwrap().chars())
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

// Keep the generic spelling for IEnumerable<T>, Nullable<T>, etc. Distinguish
// generic overloads (Func2, Func3, ...) by their CLR argument count.
fn names<'a>(types: &[CatalogType<'a>]) -> Names<'a> {
    let markers = types
        .iter()
        .filter(|t| t.definition.is_empty() || t.name == t.definition);
    let mut families = BTreeMap::new();
    for t in markers.clone().filter(|t| t.definition_index.is_some()) {
        *families.entry(identifier(t.name)).or_insert(0) += 1;
    }
    let mut result = BTreeMap::new();
    let mut used = BTreeSet::new();
    for t in markers {
        if result.contains_key(t.name) {
            continue;
        }
        let mut name = identifier(t.name);
        if let Some(&count) = families.get(&name) {
            if t.definition.is_empty() {
                name = format!("NonGeneric{name}");
            } else if count > 1 {
                write!(name, "{}", t.parameters.len()).unwrap();
            }
        }
        if !used.insert(name.clone()) {
            name = t.name.split('.').map(identifier).collect();
            assert!(used.insert(name.clone()), "ambiguous marker for {}", t.name);
        }
        result.insert(t.name, name);
    }
    result
}

fn tuple(params: &[String]) -> String {
    format!("({},)", params.join(","))
}

fn type_parameters(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("T{i}")).collect()
}

fn tuples(out: &mut String, max: usize) {
    out.push_str("impl sealed::Types<0> for () {type State=Closed;fn types(_: &mut Materializer)->[Resolved;0]{[]}}\nimpl sealed::Parameters<0> for () {}\n");
    for n in 1..=max {
        let params = type_parameters(n);
        let tuple = tuple(&params);
        let bounds = |bound: &str| {
            params
                .iter()
                .map(|p| format!("{p}:{bound}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        let state = params.iter().rev().fold("Closed".to_owned(), |tail, p| {
            format!("<{p}::State as Openness>::Union<{tail}>")
        });
        let values = params
            .iter()
            .map(|p| format!("cache.get::<{p}>()"))
            .collect::<Vec<_>>()
            .join(",");
        writeln!(out,"impl<{}> sealed::Types<{n}> for {tuple} {{type State={state}; fn types(cache:&mut Materializer)->[Resolved;{n}]{{[{values}]}}}}",bounds("StaticType")).unwrap();
        writeln!(
            out,
            "impl<{}> sealed::Parameters<{n}> for {tuple} {{}}",
            bounds("Parameter")
        )
        .unwrap();
    }
}

fn roles(t: &CatalogType<'_>, open: bool) -> Vec<&'static str> {
    let mut roles = vec!["Modifiable"];
    if !open {
        roles.push("Return");
    }
    if t.name == "System.Void" {
        return roles;
    }
    if !open {
        roles.push("Parameter");
    }
    roles.push("Argument");
    if t.is_delegate {
        roles.push("DelegateType");
    }
    if t.is_value_type {
        roles.push("ValueTypeMarker");
        if t.name != "System.Nullable`1" {
            roles.push("NonNullableValue");
        }
    } else {
        roles.push("ReferenceType");
    }
    if t.is_value_type || t.has_default_constructor && !t.is_abstract {
        roles.push("DefaultConstructor");
    }
    if t.is_by_ref_like {
        roles.push("ByRefLike");
    } else {
        roles.extend(["OrdinaryArgument", "ArrayElement"]);
    }
    roles
}

// Each entry in the metadata is either a CLR constraint flag, a self
// interface, or an interface applied to a subset of the definition's slots.
// Reject unfamiliar metadata at generation time instead of dropping a bound.
fn constraints(t: &CatalogType<'_>, names: &Names<'_>, required: &mut BTreeSet<String>) -> String {
    const NON_NULLABLE: u32 = 8;
    const CONSTRUCTOR: u32 = 16;
    const ALLOW_BY_REF_LIKE: u32 = 32;
    let mut result = String::new();
    for (i, p) in t.parameters.iter().enumerate() {
        assert_eq!(p.flags & !63, 0, "unknown generic parameter flags");
        let generic = if p.flags & ALLOW_BY_REF_LIKE == 0 {
            "OrdinaryArgument"
        } else {
            "Argument"
        };
        write!(result, "T{i}:{generic}").unwrap();
        for (flag, role) in [
            (REFERENCE, "ReferenceType"),
            (NON_NULLABLE, "NonNullableValue"),
            (CONSTRUCTOR, "DefaultConstructor"),
        ] {
            if p.flags & flag != 0 {
                write!(result, "+{role}").unwrap();
            }
        }
        if p.constraints.split('|').any(|s| s == "System.ValueType") {
            result.push_str("+ValueTypeMarker");
        }
        if p.constraints.split('|').any(|s| s == "System.Delegate") {
            result.push_str("+DelegateType");
        }
        for (family, slots) in requirements(t, i) {
            let arguments = slots
                .into_iter()
                .map(|pos| format!("T{pos}"))
                .collect::<Vec<_>>();
            required.insert(family.to_owned());
            write!(
                result,
                "+sealed::Implements<{}Definition,{}>",
                names[family],
                tuple(&arguments)
            )
            .unwrap();
        }
        result.push(',');
    }
    result
}

// The definition and all sibling arguments participate in the proof.
// In particular an implementation of IShiftOperators<X, Int32, X> is
// insufficient for IShiftOperators<X, Int64, X>.
fn interfaces(
    out: &mut String,
    types: &[CatalogType<'_>],
    names: &Names<'_>,
    required: &BTreeSet<String>,
) {
    for t in types.iter().filter(|t| names.contains_key(t.name)) {
        let name = &names[t.name];
        let n = t.parameters.len();
        let params = type_parameters(n);
        let (prefix, owner, bounds) = if n == 0 {
            ("impl".to_owned(), name.clone(), String::new())
        } else {
            let args = params.join(",");
            let tuple = tuple(&params);
            (
                format!("impl<{args}>"),
                format!("{name}<{args}>"),
                format!("where {tuple}:sealed::Arguments<{name}Definition,{n}>"),
            )
        };
        for (family, operands) in implementations(t, types, required) {
            let needs_slots = operands.iter().any(|op| matches!(op, Witness::Slot(_)));
            let args = operands
                .into_iter()
                .map(|op| match op {
                    Witness::Receiver => "Self".to_owned(),
                    Witness::Named(s) => names[s].clone(),
                    Witness::Slot(i) => params[i].clone(),
                })
                .collect::<Vec<_>>();
            let proof = format!(
                "sealed::Implements<{}Definition,{}>",
                names[family],
                tuple(&args)
            );
            writeln!(out, "{prefix} {proof} for {owner} {bounds} {{}}").unwrap();
            // The bare definition is itself a legal generic argument. It
            // supplies no concrete types for constraints involving slots.
            if n > 0 && !needs_slots {
                writeln!(out, "impl {proof} for {name}Definition {{}}").unwrap();
            }
        }
    }
}

// Reconstruct each pinned closed application *through* the typed API,
// exercising its bounds and checking the resulting assembly-qualified name.
fn applications(types: &[CatalogType<'_>], names: &Names<'_>, checks: &mut String) {
    fn marker(name: &str, types: &[CatalogType<'_>], names: &Names<'_>) -> String {
        if let Some(marker) = names.get(name) {
            return marker.clone();
        }
        let t = types
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("missing marker {name}"));
        let args = t
            .arguments
            .split('|')
            .map(|s| marker(s, types, names))
            .collect::<Vec<_>>()
            .join(",");
        format!("{}<{args}>", names[t.definition])
    }
    let mut families = BTreeSet::new();
    for (id, t) in types.iter().enumerate() {
        if !t.definition.is_empty() && t.definition != t.name {
            families.insert(t.definition);
            let name = marker(t.name, types, names);
            writeln!(checks, "closed(<{name}>::signature(),TypeId::ALL[{id}]);").unwrap();
        }
    }
    // Exercise definitions with no closed row using a witness for each bound.
    for t in types
        .iter()
        .filter(|t| t.definition_index.is_some() && !families.contains(t.name))
    {
        let args = t
            .parameters
            .iter()
            .map(|p| {
                if p.constraints == "System.Delegate" {
                    "Delegate"
                } else if p.flags & REFERENCE != 0 {
                    "Object"
                } else {
                    "Int32"
                }
            })
            .collect::<Vec<_>>()
            .join(",");
        writeln!(checks, "rebind(&<{}<{args}>>::signature());", names[t.name]).unwrap();
    }
}

pub fn generate_static_types(types: &[CatalogType<'_>], out_dir: &Path) {
    let names = names(types);
    let mut out = String::new();
    let mut required = BTreeSet::new();
    let mut checks = String::new();
    let mut emitted = BTreeSet::new();
    let max_arity = types.iter().map(|t| t.parameters.len()).max().unwrap();
    tuples(&mut out, max_arity.max(16));
    for n in 1..=32 {
        writeln!(
            out,
            "impl sealed::Rank<{n}> for () {{const RANK:ArrayRank=ArrayRank::new({n}).unwrap();}}"
        )
        .unwrap();
    }
    for (id, t) in types.iter().enumerate() {
        let Some(name) = names.get(t.name) else {
            continue;
        };
        let (marker, state) = if let Some(d) = t.definition_index {
            let n = t.parameters.len();
            assert!(n > 0);
            let params = type_parameters(n);
            let tuple = tuple(&params);
            let args = params.join(",");
            let def = format!("{name}Definition");
            let bounds = constraints(t, &names, &mut required);
            writeln!(
                out,
                "impl Definition<{n}> for {def} {{ const ID:DefinitionId=DefinitionId::ALL[{d}]; }}"
            )
            .unwrap();
            writeln!(
                out,
                "impl<{bounds}> sealed::Arguments<{def},{n}> for {tuple} {{}}"
            )
            .unwrap();
            writeln!(
                out,
                "#[doc={:?}] pub type {name}<{args}>=Constructed<{def},{tuple},{n}>;",
                t.name
            )
            .unwrap();
            for role in roles(t, false) {
                writeln!(
                    out,
                    "impl<A:sealed::Arguments<{def},{n}>> {role} for Constructed<{def},A,{n}> {{}}"
                )
                .unwrap();
            }
            (def, "Open")
        } else if emitted.insert(t.name) {
            (name.clone(), "Closed")
        } else {
            let assembly = t
                .assembly
                .split(',')
                .next()
                .unwrap()
                .split('.')
                .map(identifier)
                .collect::<String>();
            (format!("{assembly}{name}"), "Closed")
        };
        writeln!(out, "#[doc={:?}] pub enum {marker} {{}}", t.name).unwrap();
        writeln!(out, "impl sealed::Sealed for {marker} {{}}").unwrap();
        writeln!(out,"impl StaticType for {marker} {{ type State={state}; fn build(_: &mut Materializer)->Resolved {{ Resolved::named(TypeId::ALL[{id}]) }} }}").unwrap();
        for role in roles(t, t.definition_index.is_some()) {
            writeln!(out, "impl {role} for {marker} {{}}").unwrap();
        }
        writeln!(checks, "check({marker}::type_ref(), TypeId::ALL[{id}]);").unwrap();
    }
    interfaces(&mut out, types, &names, &required);
    applications(types, &names, &mut checks);
    writeln!(out,"#[cfg(test)] #[test] fn generated_markers_match_the_catalogue() {{
        fn rebind(ty:&TypeSignature) {{
            assert!(!ty.open());
            let args=ty.parameters().cloned().map(GenericArgument::try_from)
                .collect::<Result<Vec<_>,_>>().unwrap();
            let bound=TypeSignature::generic(ty.definition_id().unwrap(),args).unwrap();
            assert_eq!(ty,&bound);
        }}
        fn closed(ty:TypeSignature,id:TypeId) {{
            assert_eq!(ty.full_name(),id.name());
            assert_eq!(ty.assembly(),id.assembly());
            rebind(&ty);
        }}
        fn check(ty:TypeRef,id:TypeId) {{
            assert_eq!(ty.assembly().unwrap(),id.assembly());
            assert_eq!(GenericArgument::try_from(ty.clone()).is_ok(), !id.is_void());
            assert_eq!(ParameterType::try_from(ty.clone()).is_ok(), !id.is_void() && !id.is_generic_definition());
            assert_eq!(ReturnType::try_from(ty).is_ok(), !id.is_generic_definition());
        }}
        {checks}
    }}").unwrap();
    std::fs::write(out_dir.join("static_types.rs"), out).unwrap();
}
