//! Build checked type identities from the same reflection stream as the engine.
mod generate_constraints;
mod generate_static_types;
#[path = "../pwsh-engine/reflection_rows.rs"]
mod reflection_rows;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::PathBuf;

pub struct CatalogType<'a> {
    pub name: &'a str,
    pub expanded: String,
    pub definition: &'a str,
    pub arguments: &'a str,
    module: &'a str,
    pub assembly: &'a str,
    pub flags: u64,
    pub arity: usize,
    pub is_delegate: bool,
    pub is_value_type: bool,
    pub is_by_ref_like: bool,
    pub is_interface: bool,
    pub interfaces: &'a str,
    pub has_default_constructor: bool,
    pub is_abstract: bool,
    pub parameters: Vec<GenericParam<'a>>,
    pub metadata_only: bool,
    pub definition_index: Option<usize>,
    generic_methods: BTreeMap<i32, usize>,
}

pub struct GenericParam<'a> {
    pub name: &'a str,
    pub flags: u32,
    pub constraints: &'a str,
}

fn parts(list: &str) -> Vec<&str> {
    list.split('|').filter(|s| !s.is_empty()).collect()
}

type MethodParams<'a> = BTreeMap<usize, Vec<GenericParam<'a>>>;
fn parse<'a>(
    text: &'a str,
    flags: &mut BTreeMap<&'a str, u64>,
    method_params: &mut MethodParams<'a>,
) -> Vec<CatalogType<'a>> {
    let mut types = Vec::new();
    let mut members = Vec::new();
    let mut current = None;
    for (line, row) in reflection_rows::rows(text) {
        match row.as_slice() {
            ["F", rest @ ..] => {
                assert!(flags.is_empty() && rest.len() <= 64);
                for (i, key) in rest.iter().rev().enumerate() {
                    assert!(flags.insert(*key, 1u64 << i).is_none());
                }
            }
            ["T" | "D", ..] => {
                assert!(current.is_none());
                let metadata_only = row[0] == "D";
                assert_eq!(row.len(), 18 + usize::from(metadata_only));
                let bits = row[9].parse::<u64>().unwrap();
                let has = |property: &str| bits & flags[property] != 0;
                let is_definition = has("IsGenericTypeDefinition");
                assert_eq!(is_definition, row[1] == row[12]);
                assert!(
                    !is_definition || !metadata_only,
                    "definition has no member table: {}",
                    row[1]
                );
                current = Some(CatalogType {
                    name: row[1],
                    expanded: String::new(),
                    assembly: row[3],
                    module: row[4],
                    flags: bits,
                    interfaces: row[11],
                    definition: row[12],
                    arguments: row[13],
                    arity: parts(row[13]).len(),
                    parameters: Vec::new(),
                    definition_index: None,
                    is_delegate: row[1] == "System.Delegate"
                        || matches!(row[2], "System.Delegate" | "System.MulticastDelegate"),
                    is_value_type: has("IsValueType"),
                    is_by_ref_like: has("IsByRefLike"),
                    is_abstract: has("IsAbstract"),
                    is_interface: has("IsInterface"),
                    has_default_constructor: metadata_only && row[18] == "1",
                    metadata_only,
                    generic_methods: BTreeMap::new(),
                });
            }
            ["P", name, _, bits, _, constraints] => {
                current.as_mut().unwrap().parameters.push(GenericParam {
                    name,
                    flags: bits.parse().unwrap(),
                    constraints,
                });
            }
            ["M", ..] => members.push(row),
            ["G", member, name, bits, constraints] => {
                let index = member.parse::<usize>().unwrap();
                assert_eq!(members[index][1], "8");
                method_params.entry(index).or_default().push(GenericParam {
                    name,
                    flags: bits.parse().unwrap(),
                    constraints,
                });
            }
            ["R", list] => {
                let mut t = current.take().unwrap();
                if t.name == t.definition {
                    assert_eq!(t.arity, t.parameters.len());
                }
                for index in list.split(',').filter(|s| !s.is_empty()) {
                    let index = index.parse::<usize>().unwrap();
                    let member = &members[index];
                    if member[3] == ".ctor"
                        && member[5].parse::<u32>().unwrap() & 16 != 0
                        && member[8].is_empty()
                    {
                        t.has_default_constructor = true;
                    }
                    if member[1] == "8" && member[9] != "0" {
                        let token = member[2].parse().unwrap();
                        assert!(
                            t.generic_methods.insert(token, index).is_none(),
                            "ambiguous method on {}",
                            t.name
                        );
                    }
                }
                types.push(t);
            }
            ["A" | "B" | "E" | "I", ..] => {}
            _ => panic!("invalid catalogue row {line}: {}", row[0]),
        }
    }
    assert!(current.is_none());
    for (index, member) in members.iter().enumerate() {
        let expected = member[9].parse::<usize>().unwrap();
        assert_eq!(
            method_params.get(&index).map_or(0, Vec::len),
            expected,
            "generic arity of {}",
            member[6]
        );
    }
    // The engine indexes the member-bearing prefix in exactly this order.
    types.sort_by_key(|t| (t.metadata_only, t.name, t.assembly));
    let assembly_of = |name| types.iter().find(|t| t.name == name).unwrap().assembly;
    let core = format!(", {}", assembly_of("System.Object"));
    let automation = format!(
        ", {}",
        assembly_of("System.Management.Automation.PSReference")
    );
    let mut definitions = 0;
    for t in &mut types {
        t.expanded = t.name.replace("@C", &core).replace("@P", &automation);
        if t.definition == t.name {
            t.definition_index = Some(definitions);
            definitions += 1;
        }
    }
    types
}

fn all(out: &mut String, kind: &str, count: usize) {
    writeln!(out, "impl {kind} {{ pub const ALL: &'static [Self] = &[").unwrap();
    for i in 0..count {
        write!(out, "Self({i}),").unwrap();
    }
    out.push_str("];}\n");
}

fn emit_parameters(out: &mut String, types: &[CatalogType<'_>], params: &[GenericParam<'_>]) {
    out.push_str("&[");
    for (index, p) in params.iter().enumerate() {
        // CLR BaseType uses the last class constraint. For example, an
        // enum parameter can specify both Enum and ValueType, in that order.
        let class = parts(p.constraints)
            .into_iter()
            .rev()
            .find_map(|name| types.iter().position(|t| t.name == name && !t.is_interface))
            .map_or_else(|| "None".to_owned(), |id| format!("Some(TypeId({id}))"));
        write!(out,"ParameterInfo{{class_constraint:{class},name:{:?},flags:GenericParameterAttributes::from_bits({}).expect(\"invalid parameter flags\"),constraints:&{:?},guarantees:",p.name,p.flags,parts(p.constraints)).unwrap();
        generate_constraints::guarantees(out, types, params, index);
        out.push_str("},");
    }
    out.push(']');
}

fn generate(
    types: &[CatalogType<'_>],
    flags: &BTreeMap<&str, u64>,
    method_params: &MethodParams<'_>,
) -> String {
    let mut out = String::new();
    let mut modules = BTreeMap::new();
    for t in types {
        if let Some(other) = modules.insert(t.assembly, t.module) {
            assert_eq!(other, t.module, "multiple modules in {}", t.assembly);
        }
    }
    let (assemblies, modules): (Vec<_>, Vec<_>) = modules.into_iter().unzip();
    let definitions = types
        .iter()
        .filter_map(|t| t.definition_index.map(|i| (t.name, i)))
        .collect::<BTreeMap<_, _>>();
    let identity = |name| types.iter().position(|t| t.name == name).unwrap();
    let assembly = |name| assemblies.binary_search(&name).unwrap();
    assert!(u16::try_from(types.len()).is_ok() && u8::try_from(assemblies.len()).is_ok());
    all(&mut out, "AssemblyId", assemblies.len());
    all(&mut out, "TypeId", types.len());
    all(&mut out, "DefinitionId", definitions.len());
    writeln!(out, "static ASSEMBLIES:&[&str]=&{assemblies:?};").unwrap();
    writeln!(out, "static MODULES:&[&str]=&{modules:?};").unwrap();
    out.push_str("impl TypeFlags {\n");
    for (property, bit) in flags {
        writeln!(
            out,
            "pub const {}:Self=Self({bit});",
            reflection_rows::flag_name(property)
        )
        .unwrap();
    }
    out.push_str("}\nimpl AssemblyId {\n");
    for (key, name) in [
        ("CORE", "System.Object"),
        ("AUTOMATION", "System.Management.Automation.PSReference"),
    ] {
        writeln!(
            out,
            "pub const {key}:Self=Self({});",
            assembly(types[identity(name)].assembly)
        )
        .unwrap();
    }
    out.push_str("}\nimpl TypeId {\n");
    writeln!(
        out,
        "pub const MEMBER_COUNT:usize={};",
        types.partition_point(|t| !t.metadata_only)
    )
    .unwrap();
    for (key, name) in [
        ("OBJECT", "System.Object"),
        ("VOID", "System.Void"),
        ("INT32", "System.Int32"),
        ("STRING", "System.String"),
    ] {
        writeln!(out, "pub const {key}:Self=Self({});", identity(name)).unwrap();
    }
    out.push_str("}\nimpl DefinitionId {\n");
    for (key, name) in [
        ("NULLABLE", "System.Nullable`1"),
        ("LIST", "System.Collections.Generic.List`1"),
        (
            "IALTERNATE_EQUALITY_COMPARER",
            "System.Collections.Generic.IAlternateEqualityComparer`2",
        ),
    ] {
        writeln!(out, "pub const {key}:Self=Self({});", definitions[name]).unwrap();
    }
    out.push_str("}\nstatic DEFINITIONS:&[TypeId]=&[");
    for (i, t) in types.iter().enumerate() {
        if t.definition_index.is_some() {
            write!(out, "TypeId({i}),").unwrap();
        }
    }
    out.push_str("];\nstatic APPLICATIONS:&[&[Application]]=&[\n");
    for d in types.iter().filter(|d| d.definition_index.is_some()) {
        let mut rows = BTreeMap::new();
        for (i, t) in types
            .iter()
            .enumerate()
            .filter(|(_, t)| t.definition == d.name && t.name != d.name)
        {
            let ids = parts(t.arguments)
                .into_iter()
                .map(identity)
                .collect::<Vec<_>>();
            assert_eq!(ids.len(), d.arity);
            assert!(rows.insert(ids, i).is_none());
        }
        out.push_str("&[");
        for (args, i) in rows {
            out.push_str("Application(&[");
            for arg in args {
                write!(out, "TypeId({arg}),").unwrap();
            }
            write!(out, "],TypeId({i})),").unwrap();
        }
        out.push_str("],\n");
    }
    out.push_str("];\nstatic TYPES:&[TypeInfo]=&[\n");
    let mut exact = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    for (i, t) in types.iter().enumerate() {
        let assembly_id = assembly(t.assembly);
        for name in [t.name, t.expanded.as_str()] {
            if let Some(other) = exact.insert((name, assembly_id), i) {
                assert_eq!(i, other);
            }
            aliases.entry(name.to_ascii_lowercase()).or_insert(i);
            if let Some(short) = name.strip_prefix("System.") {
                aliases.entry(short.to_ascii_lowercase()).or_insert(i);
            }
        }
        let definition = if t.definition.is_empty() {
            "None".to_owned()
        } else {
            let def = definitions[t.definition];
            format!("Some(DefinitionId({def}))")
        };
        write!(out,"TypeInfo{{name:{:?},encoded_name:{:?},assembly:AssemblyId({assembly_id}),flags:TypeFlags({}),definition:{definition},interfaces:&{:?},arguments:&{:?},has_default_constructor:{},is_delegate:{},generic_methods:&[",t.expanded,t.name,t.flags,parts(t.interfaces),parts(t.arguments),t.has_default_constructor,t.is_delegate).unwrap();
        for (token, index) in &t.generic_methods {
            write!(out, "({token},").unwrap();
            emit_parameters(&mut out, types, &method_params[index]);
            out.push_str("),");
        }
        out.push_str("],parameters:");
        emit_parameters(&mut out, types, &t.parameters);
        out.push_str("},\n");
    }
    out.push_str("];\nstatic EXACT:&[(&str,TypeId)]=&[\n");
    for ((name, _), i) in exact {
        writeln!(out, "({name:?},TypeId({i})),").unwrap();
    }
    out.push_str("];\nstatic ALIASES:&[(&str,TypeId)]=&[\n");
    for (name, i) in aliases {
        writeln!(out, "({name:?},TypeId({i})),").unwrap();
    }
    out.push_str("];\n");
    out
}

fn main() {
    let source = "../pwsh-engine/src/members/reflection/types.tsv";
    println!("cargo:rerun-if-changed={source}");
    println!("cargo:rerun-if-changed=../pwsh-engine/reflection_rows.rs");
    println!("cargo:rerun-if-changed=generate_static_types.rs");
    println!("cargo:rerun-if-changed=generate_constraints.rs");
    let text = std::fs::read_to_string(source).unwrap();
    let mut flags = BTreeMap::new();
    let mut method_params = BTreeMap::new();
    let types = parse(&text, &mut flags, &mut method_params);
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(
        out_dir.join("type_catalog.rs"),
        generate(&types, &flags, &method_params),
    )
    .unwrap();
    generate_constraints::generate(&types, &out_dir);
    generate_static_types::generate_static_types(&types, &out_dir);
}
