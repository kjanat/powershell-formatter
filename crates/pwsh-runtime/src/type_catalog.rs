//! Compact, checked identities for the CLR metadata pinned by the engine.
//! Indexes are local to this catalogue and are never serialized as names.
//!
//! ```compile_fail
//! use pwsh_runtime::TypeId;
//! let invalid = TypeId(65535);
//! ```
//! ```compile_fail
//! use pwsh_runtime::DefinitionId;
//! let invalid = DefinitionId(0);
//! ```
//! ```compile_fail
//! use pwsh_runtime::AssemblyId;
//! let invalid = AssemblyId(0);
//! ```
use crate::enums::GenericParameterAttributes;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct TypeId(u16);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct DefinitionId(u16);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct AssemblyId(u8);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct TypeFlags(u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum ProofOperand {
    Variable(usize),
    Named(TypeId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct ParameterProof(pub DefinitionId, pub &'static [ProofOperand]);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ParameterInfo {
    pub name: &'static str,
    pub flags: GenericParameterAttributes,
    pub constraints: &'static [&'static str],
    pub class_constraint: Option<TypeId>,
    pub(crate) guarantees: &'static [ParameterProof],
}

struct Application(&'static [TypeId], TypeId);

struct TypeInfo {
    name: &'static str,
    encoded_name: &'static str,
    assembly: AssemblyId,
    flags: TypeFlags,
    definition: Option<DefinitionId>,
    parameters: &'static [ParameterInfo],
    arguments: &'static [&'static str],
    interfaces: &'static [&'static str],
    has_default_constructor: bool,
    is_delegate: bool,
    generic_methods: &'static [(i32, &'static [ParameterInfo])],
}

include!(concat!(env!("OUT_DIR"), "/type_catalog.rs"));

impl TypeFlags {
    pub const fn bits(self) -> u64 {
        self.0
    }
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl AssemblyId {
    pub fn lookup(full_name: &str) -> Option<Self> {
        ASSEMBLIES
            .binary_search(&full_name)
            .ok()
            .map(|i| Self::ALL[i])
    }
    pub const fn index(self) -> usize {
        self.0 as usize
    }
    pub const fn name(self) -> &'static str {
        ASSEMBLIES[self.index()]
    }
    pub const fn module(self) -> &'static str {
        MODULES[self.index()]
    }
}

impl TypeId {
    /// Resolve a CLR full name or its interned catalogue spelling.
    pub fn lookup(name: &str) -> Option<Self> {
        let start = EXACT.partition_point(|&(n, _)| n < name);
        EXACT
            .get(start)
            .filter(|&&(n, _)| n == name)
            .map(|&(_, id)| id)
    }

    /// Private implementation types in separate assemblies can share a full name.
    pub fn lookup_in(name: &str, assembly: AssemblyId) -> Option<Self> {
        EXACT
            .binary_search_by_key(&(name, assembly), |&(n, id)| (n, id.assembly()))
            .ok()
            .map(|i| EXACT[i].1)
    }

    /// The PowerShell name lookup also accepts aliases omitting System.
    pub fn find(name: &str) -> Option<Self> {
        ALIASES
            .binary_search_by(|(alias, _)| {
                alias
                    .bytes()
                    .cmp(name.bytes().map(|c| c.to_ascii_lowercase()))
            })
            .ok()
            .map(|i| ALIASES[i].1)
    }

    pub const fn index(self) -> usize {
        self.0 as usize
    }
    const fn info(self) -> &'static TypeInfo {
        &TYPES[self.index()]
    }
    pub const fn name(self) -> &'static str {
        self.info().name
    }
    pub const fn encoded_name(self) -> &'static str {
        self.info().encoded_name
    }
    pub const fn assembly(self) -> AssemblyId {
        self.info().assembly
    }
    pub const fn module(self) -> &'static str {
        self.assembly().module()
    }
    pub const fn flags(self) -> TypeFlags {
        self.info().flags
    }
    pub const fn is_value_type(self) -> bool {
        self.flags().contains(TypeFlags::IS_VALUE_TYPE)
    }
    pub const fn is_by_ref_like(self) -> bool {
        self.flags().contains(TypeFlags::IS_BY_REF_LIKE)
    }
    pub const fn is_generic_definition(self) -> bool {
        self.flags().contains(TypeFlags::IS_GENERIC_TYPE_DEFINITION)
    }
    pub const fn is_interface(self) -> bool {
        self.flags().contains(TypeFlags::IS_INTERFACE)
    }
    pub const fn is_abstract(self) -> bool {
        self.flags().contains(TypeFlags::IS_ABSTRACT)
    }
    pub const fn is_void(self) -> bool {
        self.0 == Self::VOID.0
    }
    pub(crate) const fn is_delegate(self) -> bool {
        self.info().is_delegate
    }
    pub const fn has_default_constructor(self) -> bool {
        self.info().has_default_constructor
    }
    pub const fn arguments(self) -> &'static [&'static str] {
        self.info().arguments
    }
    pub const fn interfaces(self) -> &'static [&'static str] {
        self.info().interfaces
    }
    pub const fn definition(self) -> Option<DefinitionId> {
        self.info().definition
    }
    pub const fn as_definition(self) -> Option<DefinitionId> {
        if self.is_generic_definition() {
            self.definition()
        } else {
            None
        }
    }
    pub const fn arity(self) -> usize {
        match self.definition() {
            Some(d) => d.arity(),
            None => 0,
        }
    }
    /// Return the generic parameters for a recorded generic method.
    pub fn method_parameters(self, token: i32) -> Option<&'static [ParameterInfo]> {
        let methods = self.info().generic_methods;
        methods
            .binary_search_by_key(&token, |&(t, _)| t)
            .ok()
            .map(|i| methods[i].1)
    }
    pub fn method_arity(self, token: i32) -> Option<usize> {
        Some(self.method_parameters(token)?.len())
    }
    pub fn method_parameter(self, token: i32, index: usize) -> Option<&'static str> {
        Some(self.method_parameters(token)?.get(index)?.name)
    }
    pub fn method_parameter_flags(
        self,
        token: i32,
        index: usize,
    ) -> Option<GenericParameterAttributes> {
        Some(self.method_parameters(token)?.get(index)?.flags)
    }
}

impl DefinitionId {
    /// Resolve an interned closed type directly from the child identities.
    /// No name expansion or temporary argument allocation is required.
    pub(crate) fn application(self, args: &[crate::GenericArgument]) -> Option<TypeId> {
        let rows = APPLICATIONS[self.index()];
        let i = rows
            .binary_search_by(|row| {
                row.0
                    .iter()
                    .copied()
                    .map(Some)
                    .cmp(args.iter().map(|arg| arg.as_type().catalog_id()))
            })
            .ok()?;
        Some(rows[i].1)
    }

    pub fn lookup(name: &str) -> Option<Self> {
        TypeId::lookup(name)?.as_definition()
    }
    pub const fn index(self) -> usize {
        self.0 as usize
    }
    pub const fn type_id(self) -> TypeId {
        DEFINITIONS[self.index()]
    }
    pub const fn name(self) -> &'static str {
        self.type_id().name()
    }
    pub const fn assembly(self) -> AssemblyId {
        self.type_id().assembly()
    }
    pub const fn flags(self) -> TypeFlags {
        self.type_id().flags()
    }
    pub const fn is_value_type(self) -> bool {
        self.type_id().is_value_type()
    }
    pub const fn is_by_ref_like(self) -> bool {
        self.type_id().is_by_ref_like()
    }
    pub const fn arity(self) -> usize {
        self.parameters().len()
    }
    pub const fn parameters(self) -> &'static [ParameterInfo] {
        self.type_id().info().parameters
    }
}
