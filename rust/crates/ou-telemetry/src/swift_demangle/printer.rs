//! Simplified Swift demangle tree printer and type sugar rendering.

use super::*;

/// `Demangle::genericParameterName`: A, B, ..., Z, AB, ...; A1 one level in.
pub(super) fn generic_parameter_name(depth: i64, index: i64) -> String {
    let mut name = String::new();
    let mut rest = index;
    loop {
        let letter = u8::try_from(rest.rem_euclid(26)).unwrap_or(0);
        name.push(char::from(b'A' + letter));
        rest /= 26;
        if rest == 0 {
            break;
        }
    }
    if depth != 0 {
        format!("{name}{depth}")
    } else {
        name
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TypePrinting {
    NoType,
    WithColon,
    FunctionStyle,
}

/// Kinds whose printed form needs no parentheses before "?" or ".Type".
pub(super) fn is_simple_type_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::BoundGenericClass
            | Kind::BoundGenericEnum
            | Kind::BoundGenericStructure
            | Kind::BoundGenericProtocol
            | Kind::BoundGenericTypeAlias
            | Kind::BoundGenericFunction
            | Kind::BuiltinTypeName
            | Kind::Class
            | Kind::DependentGenericType
            | Kind::DependentMemberType
            | Kind::DependentGenericParamType
            | Kind::DynamicSelf
            | Kind::Enum
            | Kind::ExistentialMetatype
            | Kind::Metatype
            | Kind::MetatypeRepresentation
            | Kind::Module
            | Kind::Tuple
            | Kind::Protocol
            | Kind::ReturnType
            | Kind::Structure
            | Kind::TupleElementName
            | Kind::TypeAlias
            | Kind::TypeList
            | Kind::LabelList
    )
}

/// The function types an entity's labels print against.
pub(super) fn is_function_style_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::FunctionType
            | Kind::NoEscapeFunctionType
            | Kind::UncurriedFunctionType
            | Kind::CFunctionPointer
            | Kind::ThinFunctionType
    )
}

/// Every function type, printed as a type.
pub(super) fn is_function_type_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::FunctionType
            | Kind::UncurriedFunctionType
            | Kind::NoEscapeFunctionType
            | Kind::AutoClosureType
            | Kind::EscapingAutoClosureType
            | Kind::ThinFunctionType
            | Kind::CFunctionPointer
            | Kind::ObjCBlock
            | Kind::EscapingObjCBlock
    )
}

pub(super) fn accessor_name(kind: Kind) -> Option<&'static str> {
    Some(match kind {
        Kind::OwningAddressor => "owningAddressor",
        Kind::OwningMutableAddressor => "owningMutableAddressor",
        Kind::NativeOwningAddressor => "nativeOwningAddressor",
        Kind::NativeOwningMutableAddressor => "nativeOwningMutableAddressor",
        Kind::NativePinningAddressor => "nativePinningAddressor",
        Kind::NativePinningMutableAddressor => "nativePinningMutableAddressor",
        Kind::UnsafeAddressor => "unsafeAddressor",
        Kind::UnsafeMutableAddressor => "unsafeMutableAddressor",
        Kind::GlobalGetter | Kind::Getter => "getter",
        Kind::Setter => "setter",
        Kind::MaterializeForSet => "materializeForSet",
        Kind::WillSet => "willset",
        Kind::DidSet => "didset",
        Kind::ReadAccessor => "read",
        Kind::ModifyAccessor => "modify",
        Kind::InitAccessor => "init",
        _ => return None,
    })
}

pub(super) fn outlined_prefix(kind: Kind) -> Option<&'static str> {
    Some(match kind {
        Kind::OutlinedRetain => "outlined retain of ",
        Kind::OutlinedRelease => "outlined release of ",
        Kind::OutlinedInitializeWithTake | Kind::OutlinedInitializeWithTakeNoValueWitness => {
            "outlined init with take of "
        }
        Kind::OutlinedInitializeWithCopy | Kind::OutlinedInitializeWithCopyNoValueWitness => {
            "outlined init with copy of "
        }
        Kind::OutlinedAssignWithTake | Kind::OutlinedAssignWithTakeNoValueWitness => {
            "outlined assign with take of "
        }
        Kind::OutlinedAssignWithCopy | Kind::OutlinedAssignWithCopyNoValueWitness => {
            "outlined assign with copy of "
        }
        Kind::OutlinedDestroy | Kind::OutlinedDestroyNoValueWitness => "outlined destroy of ",
        _ => return None,
    })
}

pub(super) fn prefix_then_child(kind: Kind) -> Option<&'static str> {
    Some(match kind {
        Kind::Static => "static ",
        Kind::CurryThunk => "curry thunk of ",
        Kind::DispatchThunk => "dispatch thunk of ",
        Kind::TypeMetadataAccessFunction => "type metadata accessor for ",
        Kind::TypeMetadataInstantiationFunction => "type metadata instantiation function for ",
        Kind::TypeMetadataCompletionFunction => "type metadata completion function for ",
        Kind::MethodLookupFunction => "method lookup function for ",
        Kind::InOut => "inout ",
        Kind::Isolated => "isolated ",
        Kind::Sending => "sending ",
        Kind::Shared => "__shared ",
        Kind::Owned => "__owned ",
        Kind::Weak => "weak ",
        Kind::Unowned => "unowned ",
        Kind::Unmanaged => "unowned(unsafe) ",
        _ => return None,
    })
}

pub(super) fn key_path_prefix(kind: Kind) -> Option<&'static str> {
    Some(match kind {
        Kind::KeyPathGetterThunkHelper => "key path getter for ",
        Kind::KeyPathSetterThunkHelper => "key path setter for ",
        Kind::KeyPathUnappliedMethodThunkHelper => "key path unapplied method ",
        Kind::KeyPathAppliedMethodThunkHelper => "key path applied method ",
        _ => return None,
    })
}

pub(super) fn is_specialization_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::FunctionSignatureSpecialization
            | Kind::GenericPartialSpecialization
            | Kind::GenericPartialSpecializationNotReAbstracted
            | Kind::GenericSpecialization
            | Kind::GenericSpecializationInResilienceDomain
            | Kind::GenericSpecializationPrespecialized
            | Kind::GenericSpecializationNotReAbstracted
            | Kind::InlinedGenericFunction
    )
}

/// `NodePrinter.cpp` with `SimplifiedUIDemangleOptions()`: no module names, no extension
/// contexts, no parameter or entity types, no where clauses, no specialization or conformance
/// details, short thunk names, sugar on.
pub(super) struct SimplifiedPrinter<'a> {
    pub(super) nodes: &'a [Node],
    pub(super) out: String,
    pub(super) specialization_prefix_printed: bool,
    pub(super) steps: usize,
}

pub(super) type P = Res<Option<Id>>;

impl<'a> SimplifiedPrinter<'a> {
    pub(super) fn new(nodes: &'a [Node]) -> Self {
        Self {
            nodes,
            out: String::new(),
            specialization_prefix_printed: false,
            steps: 0,
        }
    }

    pub(super) fn print_root(mut self, root: Id) -> Res<String> {
        self.print(root, 0, false)?;
        Ok(self.out)
    }

    pub(super) fn node(&self, id: Id) -> Res<&'a Node> {
        self.nodes.get(id).ok_or(NotReadable)
    }

    pub(super) fn kind(&self, id: Id) -> Res<Kind> {
        Ok(self.node(id)?.kind)
    }

    pub(super) fn children_len(&self, id: Id) -> Res<usize> {
        Ok(self.node(id)?.children.len())
    }

    pub(super) fn write(&mut self, text: &str) -> Res<()> {
        self.out.push_str(text);
        if self.out.len() > MAX_OUTPUT_LENGTH {
            return Err(NotReadable);
        }
        Ok(())
    }

    pub(super) fn child(&self, node: Id, index: usize) -> Res<Id> {
        // The real printer prints "<null node pointer>" or worse.
        self.node(node)?
            .children
            .get(index)
            .copied()
            .ok_or(NotReadable)
    }

    pub(super) fn child_if(&self, node: Id, kind: Kind) -> Res<Option<Id>> {
        for found in &self.node(node)?.children {
            if self.kind(*found)? == kind {
                return Ok(Some(*found));
            }
        }
        Ok(None)
    }

    pub(super) fn print_children(
        &mut self,
        node: Id,
        depth: usize,
        separator: Option<&str>,
    ) -> Res<()> {
        let children = self.node(node)?.children.clone();
        for (index, found) in children.into_iter().enumerate() {
            if let Some(separator) = separator {
                if index > 0 {
                    self.write(separator)?;
                }
            }
            self.print(found, depth + 1, false)?;
        }
        Ok(())
    }

    pub(super) fn text_of(&self, node: Id) -> Res<&'a str> {
        self.node(node)?.text.as_deref().ok_or(NotReadable)
    }

    pub(super) fn index_of(&self, node: Id) -> Res<i64> {
        self.node(node)?.index.ok_or(NotReadable)
    }

    pub(super) fn print(&mut self, node: Id, depth: usize, as_prefix_context: bool) -> P {
        self.steps += 1;
        if depth > MAX_PRINT_DEPTH || self.steps > MAX_PRINT_STEPS {
            return Err(NotReadable);
        }
        let kind = self.kind(node)?;

        if let Some(prefix) = prefix_then_child(kind) {
            self.write(prefix)?;
            let child = self.child(node, 0)?;
            self.print(child, depth + 1, false)?;
            return Ok(None);
        }

        if let Some(prefix) = outlined_prefix(kind) {
            self.write(prefix)?;
            let child = self.child(node, 0)?;
            self.print(child, depth + 1, false)?;
            return Ok(None);
        }

        if let Some(name) = accessor_name(kind) {
            let child = self.child(node, 0)?;
            return self.print_abstract_storage(child, depth, as_prefix_context, name);
        }

        if is_specialization_kind(kind) {
            if !self.specialization_prefix_printed {
                self.write("specialized ")?;
                self.specialization_prefix_printed = true;
            }
            return Ok(None);
        }

        if is_function_type_kind(kind) {
            self.print_function_type(None, node, depth)?;
            return Ok(None);
        }

        match kind {
            Kind::OutlinedCopy
            | Kind::OutlinedConsume
            | Kind::Extension
            | Kind::Variable
            | Kind::Function
            | Kind::BoundGenericFunction
            | Kind::Subscript
            | Kind::ExplicitClosure
            | Kind::ImplicitClosure
            | Kind::Global
            | Kind::Initializer
            | Kind::PropertyWrapperBackingInitializer
            | Kind::PropertyWrappedFieldInitAccessor
            | Kind::PropertyWrapperInitFromProjectedValue
            | Kind::DefaultArgumentInitializer
            | Kind::Type
            | Kind::Class
            | Kind::Structure
            | Kind::Enum
            | Kind::Protocol
            | Kind::TypeAlias
            | Kind::LocalDeclName
            | Kind::PrivateDeclName
            | Kind::Module
            | Kind::Identifier
            | Kind::BuiltinTypeName
            | Kind::MetatypeRepresentation
            | Kind::Index
            | Kind::Number
            | Kind::ArgumentTuple
            | Kind::Tuple
            | Kind::TupleElement
            | Kind::TupleElementName
            | Kind::ReturnType => self.print_decl_or_literal(kind, node, depth, as_prefix_context),
            Kind::NonObjCAttribute
            | Kind::ObjCAttribute
            | Kind::DirectMethodReferenceAttribute
            | Kind::DynamicAttribute
            | Kind::InfixOperator
            | Kind::PrefixOperator
            | Kind::PostfixOperator
            | Kind::LazyProtocolWitnessTableAccessor
            | Kind::ProtocolWitness
            | Kind::BaseWitnessTableAccessor
            | Kind::KeyPathGetterThunkHelper
            | Kind::KeyPathSetterThunkHelper
            | Kind::KeyPathUnappliedMethodThunkHelper
            | Kind::KeyPathAppliedMethodThunkHelper
            | Kind::PartialApplyForwarder
            | Kind::PartialApplyObjCForwarder
            | Kind::MergedFunction
            | Kind::AsyncAwaitResumePartialFunction
            | Kind::AsyncSuspendResumePartialFunction
            | Kind::OpaqueReturnTypeIndex
            | Kind::ValueWitness
            | Kind::BoundGenericClass
            | Kind::BoundGenericStructure
            | Kind::BoundGenericEnum
            | Kind::BoundGenericProtocol
            | Kind::BoundGenericTypeAlias
            | Kind::DynamicSelf
            | Kind::Metatype
            | Kind::ExistentialMetatype
            | Kind::ProtocolList
            | Kind::ProtocolListWithClass
            | Kind::ProtocolListWithAnyObject => self.print_witness_or_type_form(kind, node, depth),
            Kind::Allocator
            | Kind::Constructor
            | Kind::Destructor
            | Kind::Deallocator
            | Kind::IsolatedDeallocator
            | Kind::IVarInitializer
            | Kind::IVarDestroyer
            | Kind::ProtocolConformance
            | Kind::TypeList
            | Kind::LabelList
            | Kind::DependentGenericSignature
            | Kind::DependentGenericParamType
            | Kind::DependentGenericType
            | Kind::DependentMemberType
            | Kind::DependentAssociatedTypeRef
            | Kind::ConcurrentFunctionType
            | Kind::GlobalActorFunctionType
            | Kind::IsolatedAnyFunctionType
            | Kind::NonIsolatedCallerFunctionType
            | Kind::OpaqueReturnType
            | Kind::OpaqueReturnTypeOf
            | Kind::OpaqueType
            | Kind::GlobalVariableOnceFunction
            | Kind::GlobalVariableOnceDeclList => {
                self.print_lifecycle_or_generic(kind, node, depth, as_prefix_context)
            }
            // Markers, requirements, specialization details and reference storage: never
            // printed with these options, or not worth a guess.
            _ => Err(NotReadable),
        }
    }

    fn print_decl_or_literal(
        &mut self,
        kind: Kind,
        node: Id,
        depth: usize,
        as_prefix_context: bool,
    ) -> P {
        match kind {
            Kind::OutlinedCopy | Kind::OutlinedConsume => {
                self.write(if kind == Kind::OutlinedCopy {
                    "outlined copy of "
                } else {
                    "outlined consume of "
                })?;
                let first = self.child(node, 0)?;
                self.print(first, depth + 1, false)?;
                if self.children_len(node)? > 1 {
                    let second = self.child(node, 1)?;
                    self.print(second, depth + 1, false)?;
                }
                Ok(None)
            }
            Kind::Extension => {
                // Extension contexts are not shown; a constrained one's <A> is.
                let extended = self.child(node, 1)?;
                self.print(extended, depth + 1, false)?;
                if self.children_len(node)? == 3 {
                    let signature = self.child(node, 2)?;
                    self.print(signature, depth + 1, false)?;
                }
                Ok(None)
            }
            Kind::Variable => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::WithColon,
                true,
                "",
                -1,
                "",
            ),
            Kind::Function | Kind::BoundGenericFunction => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::FunctionStyle,
                true,
                "",
                -1,
                "",
            ),
            Kind::Subscript => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::FunctionStyle,
                false,
                "",
                -1,
                "subscript",
            ),
            Kind::ExplicitClosure | Kind::ImplicitClosure => {
                let index_node = self.child(node, 1)?;
                let index = self.index_of(index_node)?;
                if index >= INT_MAX {
                    // The real printer's int overflows here.
                    return Err(NotReadable);
                }
                self.print_entity(
                    node,
                    depth,
                    as_prefix_context,
                    TypePrinting::NoType,
                    false,
                    if kind == Kind::ExplicitClosure {
                        "closure #"
                    } else {
                        "implicit closure #"
                    },
                    index + 1,
                    "",
                )
            }
            Kind::Global => {
                self.print_children(node, depth, None)?;
                Ok(None)
            }
            Kind::Initializer => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::NoType,
                false,
                "variable initialization expression",
                -1,
                "",
            ),
            Kind::PropertyWrapperBackingInitializer => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::NoType,
                false,
                "property wrapper backing initializer",
                -1,
                "",
            ),
            Kind::PropertyWrappedFieldInitAccessor => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::NoType,
                false,
                "property wrapped field init accessor",
                -1,
                "",
            ),
            Kind::PropertyWrapperInitFromProjectedValue => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::NoType,
                false,
                "property wrapper init from projected value",
                -1,
                "",
            ),
            Kind::DefaultArgumentInitializer => {
                let index_node = self.child(node, 1)?;
                let index = self.index_of(index_node)?;
                self.print_entity(
                    node,
                    depth,
                    as_prefix_context,
                    TypePrinting::NoType,
                    false,
                    "default argument ",
                    index,
                    "",
                )
            }
            Kind::Type => {
                let child = self.child(node, 0)?;
                self.print(child, depth + 1, false)?;
                Ok(None)
            }
            Kind::Class | Kind::Structure | Kind::Enum | Kind::Protocol | Kind::TypeAlias => self
                .print_entity(
                    node,
                    depth,
                    as_prefix_context,
                    TypePrinting::NoType,
                    true,
                    "",
                    -1,
                    "",
                ),
            Kind::LocalDeclName => {
                let name = self.child(node, 1)?;
                self.print(name, depth + 1, false)?;
                let discriminator = self.child(node, 0)?;
                let index = self.index_of(discriminator)?;
                self.write(&format!(" #{}", index + 1))?;
                Ok(None)
            }
            Kind::PrivateDeclName => {
                // The discriminator is not shown.
                if self.children_len(node)? > 1 {
                    let name = self.child(node, 1)?;
                    self.print(name, depth + 1, false)?;
                }
                Ok(None)
            }
            Kind::Module => Ok(None),
            Kind::Identifier | Kind::BuiltinTypeName | Kind::MetatypeRepresentation => {
                let text = self.text_of(node)?;
                self.write(text)?;
                Ok(None)
            }
            Kind::Index | Kind::Number => {
                let index = self.index_of(node)?;
                self.write(&index.to_string())?;
                Ok(None)
            }
            Kind::ArgumentTuple => {
                self.print_function_parameters(None, node, depth)?;
                Ok(None)
            }
            Kind::Tuple => {
                self.write("(")?;
                self.print_children(node, depth, Some(", "))?;
                self.write(")")?;
                Ok(None)
            }
            Kind::TupleElement => {
                if let Some(label) = self.child_if(node, Kind::TupleElementName)? {
                    let text = self.text_of(label)?;
                    self.write(&format!("{text}: "))?;
                }
                let Some(type_node) = self.child_if(node, Kind::Type)? else {
                    return Err(NotReadable);
                };
                self.print(type_node, depth + 1, false)?;
                if self.child_if(node, Kind::VariadicMarker)?.is_some() {
                    self.write("...")?;
                }
                Ok(None)
            }
            Kind::TupleElementName => {
                let text = self.text_of(node)?;
                self.write(&format!("{text}: "))?;
                Ok(None)
            }
            Kind::ReturnType => {
                if self.children_len(node)? == 0 {
                    let text = self.text_of(node)?;
                    self.write(text)?;
                } else {
                    self.print_children(node, depth, None)?;
                }
                Ok(None)
            }
            _ => Err(NotReadable),
        }
    }

    fn print_witness_or_type_form(&mut self, kind: Kind, node: Id, depth: usize) -> P {
        match kind {
            Kind::NonObjCAttribute => {
                self.write("@nonobjc ")?;
                Ok(None)
            }
            Kind::ObjCAttribute => {
                self.write("@objc ")?;
                Ok(None)
            }
            Kind::DirectMethodReferenceAttribute => {
                self.write("super ")?;
                Ok(None)
            }
            Kind::DynamicAttribute => {
                self.write("dynamic ")?;
                Ok(None)
            }
            Kind::InfixOperator => {
                let text = self.text_of(node)?;
                self.write(&format!("{text} infix"))?;
                Ok(None)
            }
            Kind::PrefixOperator => {
                let text = self.text_of(node)?;
                self.write(&format!("{text} prefix"))?;
                Ok(None)
            }
            Kind::PostfixOperator => {
                let text = self.text_of(node)?;
                self.write(&format!("{text} postfix"))?;
                Ok(None)
            }
            Kind::LazyProtocolWitnessTableAccessor => {
                self.write("lazy protocol witness table accessor for type ")?;
                let type_node = self.child(node, 0)?;
                self.print(type_node, depth + 1, false)?;
                self.write(" and conformance ")?;
                let conformance = self.child(node, 1)?;
                self.print(conformance, depth + 1, false)?;
                Ok(None)
            }
            Kind::ProtocolWitness => {
                self.write("protocol witness for ")?;
                let entity = self.child(node, 1)?;
                self.print(entity, depth + 1, false)?;
                self.write(" in conformance ")?;
                let conformance = self.child(node, 0)?;
                self.print(conformance, depth + 1, false)?;
                Ok(None)
            }
            Kind::BaseWitnessTableAccessor => {
                self.write("base witness table accessor for ")?;
                let protocol = self.child(node, 1)?;
                self.print(protocol, depth + 1, false)?;
                self.write(" in ")?;
                let conformance = self.child(node, 0)?;
                self.print(conformance, depth + 1, false)?;
                Ok(None)
            }
            Kind::KeyPathGetterThunkHelper
            | Kind::KeyPathSetterThunkHelper
            | Kind::KeyPathUnappliedMethodThunkHelper
            | Kind::KeyPathAppliedMethodThunkHelper => {
                self.write(key_path_prefix(kind).unwrap_or_default())?;
                let first = self.child(node, 0)?;
                self.print(first, depth + 1, false)?;
                self.write(" : ")?;
                for index in 1..self.children_len(node)? {
                    let found = self.child(node, index)?;
                    if self.kind(found)? == Kind::IsSerialized {
                        self.write(", serialized")?;
                    } else {
                        self.print(found, depth + 1, false)?;
                    }
                }
                Ok(None)
            }
            Kind::PartialApplyForwarder | Kind::PartialApplyObjCForwarder => {
                self.write("partial apply")?;
                if self.children_len(node)? > 0 {
                    self.write(" for ")?;
                    self.print_children(node, depth, None)?;
                }
                Ok(None)
            }
            Kind::MergedFunction
            | Kind::AsyncAwaitResumePartialFunction
            | Kind::AsyncSuspendResumePartialFunction
            | Kind::OpaqueReturnTypeIndex => Ok(None),
            Kind::ValueWitness => {
                let text = self.text_of(node)?;
                self.write(&format!("{text} for "))?;
                let type_node = self.child(node, 0)?;
                self.print(type_node, depth + 1, false)?;
                Ok(None)
            }
            Kind::BoundGenericClass
            | Kind::BoundGenericStructure
            | Kind::BoundGenericEnum
            | Kind::BoundGenericProtocol
            | Kind::BoundGenericTypeAlias => {
                self.print_bound_generic(node, depth)?;
                Ok(None)
            }
            Kind::DynamicSelf => {
                self.write("Self")?;
                Ok(None)
            }
            Kind::Metatype => {
                let mut index = 0;
                if self.children_len(node)? == 2 {
                    let representation = self.child(node, 0)?;
                    self.print(representation, depth + 1, false)?;
                    self.write(" ")?;
                    index += 1;
                }
                let type_holder = self.child(node, index)?;
                let type_node = self.child(type_holder, 0)?;
                self.print_with_parens(type_node, depth)?;
                let existential = self.is_existential_type(type_node)?;
                self.write(if existential { ".Protocol" } else { ".Type" })?;
                Ok(None)
            }
            Kind::ExistentialMetatype => {
                let mut index = 0;
                if self.children_len(node)? == 2 {
                    let representation = self.child(node, 0)?;
                    self.print(representation, depth + 1, false)?;
                    self.write(" ")?;
                    index += 1;
                }
                let type_node = self.child(node, index)?;
                self.print(type_node, depth + 1, false)?;
                self.write(".Type")?;
                Ok(None)
            }
            Kind::ProtocolList => {
                let type_list = self.child(node, 0)?;
                if self.children_len(type_list)? == 0 {
                    self.write("Any")?;
                } else {
                    self.print_children(type_list, depth, Some(" & "))?;
                }
                Ok(None)
            }
            Kind::ProtocolListWithClass => {
                let protocols = self.child(node, 0)?;
                let superclass = self.child(node, 1)?;
                self.print(superclass, depth + 1, false)?;
                self.write(" & ")?;
                let type_list = self.child(protocols, 0)?;
                self.print_children(type_list, depth, Some(" & "))?;
                Ok(None)
            }
            Kind::ProtocolListWithAnyObject => {
                let protocols = self.child(node, 0)?;
                let type_list = self.child(protocols, 0)?;
                if self.children_len(type_list)? > 0 {
                    self.print_children(type_list, depth, Some(" & "))?;
                    self.write(" & ")?;
                }
                // QualifyEntities and DisplayStdlibModule stay on when simplified.
                self.write("Swift.AnyObject")?;
                Ok(None)
            }
            _ => Err(NotReadable),
        }
    }

    fn print_lifecycle_or_generic(
        &mut self,
        kind: Kind,
        node: Id,
        depth: usize,
        as_prefix_context: bool,
    ) -> P {
        match kind {
            Kind::Allocator => {
                let first = self.child(node, 0)?;
                let name = if self.kind(first)? == Kind::Class {
                    "__allocating_init"
                } else {
                    "init"
                };
                self.print_entity(
                    node,
                    depth,
                    as_prefix_context,
                    TypePrinting::FunctionStyle,
                    false,
                    name,
                    -1,
                    "",
                )
            }
            Kind::Constructor => {
                let has_name = self.children_len(node)? > 2;
                self.print_entity(
                    node,
                    depth,
                    as_prefix_context,
                    TypePrinting::FunctionStyle,
                    has_name,
                    "init",
                    -1,
                    "",
                )
            }
            Kind::Destructor => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::NoType,
                false,
                "deinit",
                -1,
                "",
            ),
            Kind::Deallocator | Kind::IsolatedDeallocator => {
                let first = self.child(node, 0)?;
                let name = match (kind, self.kind(first)? == Kind::Class) {
                    (Kind::Deallocator, true) => "__deallocating_deinit",
                    (_, true) => "__isolated_deallocating_deinit",
                    (_, false) => "deinit",
                };
                self.print_entity(
                    node,
                    depth,
                    as_prefix_context,
                    TypePrinting::NoType,
                    false,
                    name,
                    -1,
                    "",
                )
            }
            Kind::IVarInitializer => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::NoType,
                false,
                "__ivar_initializer",
                -1,
                "",
            ),
            Kind::IVarDestroyer => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::NoType,
                false,
                "__ivar_destroyer",
                -1,
                "",
            ),
            Kind::ProtocolConformance => {
                // The conforming type only: the protocol and module are not shown.
                let type_node = self.child(node, 0)?;
                self.print(type_node, depth + 1, false)?;
                Ok(None)
            }
            Kind::TypeList => {
                self.print_children(node, depth, None)?;
                Ok(None)
            }
            Kind::LabelList => Ok(None),
            Kind::DependentGenericSignature => {
                self.print_generic_signature(node)?;
                Ok(None)
            }
            Kind::DependentGenericParamType => {
                let depth_node = self.child(node, 0)?;
                let index_node = self.child(node, 1)?;
                let name =
                    generic_parameter_name(self.index_of(depth_node)?, self.index_of(index_node)?);
                self.write(&name)?;
                Ok(None)
            }
            Kind::DependentGenericType => {
                let dependent_type = self.child(node, 1)?;
                let signature = self.child(node, 0)?;
                self.print(signature, depth + 1, false)?;
                if self.need_space_before_type(dependent_type)? {
                    self.write(" ")?;
                }
                self.print(dependent_type, depth + 1, false)?;
                Ok(None)
            }
            Kind::DependentMemberType => {
                let base = self.child(node, 0)?;
                self.print(base, depth + 1, false)?;
                self.write(".")?;
                let member = self.child(node, 1)?;
                self.print(member, depth + 1, false)?;
                Ok(None)
            }
            Kind::DependentAssociatedTypeRef => {
                if self.children_len(node)? > 1 {
                    let protocol = self.child(node, 1)?;
                    self.print(protocol, depth + 1, false)?;
                    self.write(".")?;
                }
                let name = self.child(node, 0)?;
                self.print(name, depth + 1, false)?;
                Ok(None)
            }
            Kind::ConcurrentFunctionType => {
                self.write("@Sendable ")?;
                Ok(None)
            }
            Kind::GlobalActorFunctionType => {
                if self.children_len(node)? > 0 {
                    self.write("@")?;
                    let actor = self.child(node, 0)?;
                    self.print(actor, depth + 1, false)?;
                    self.write(" ")?;
                }
                Ok(None)
            }
            Kind::IsolatedAnyFunctionType => {
                self.write("@isolated(any) ")?;
                Ok(None)
            }
            Kind::NonIsolatedCallerFunctionType => {
                self.write("nonisolated(nonsending) ")?;
                Ok(None)
            }
            Kind::OpaqueReturnType => {
                self.write("some")?;
                Ok(None)
            }
            Kind::OpaqueReturnTypeOf => {
                self.write("<<opaque return type of ")?;
                self.print_children(node, depth, None)?;
                self.write(">>")?;
                Ok(None)
            }
            Kind::OpaqueType => {
                let name = self.child(node, 0)?;
                self.print(name, depth + 1, false)?;
                self.write(".")?;
                let index = self.child(node, 1)?;
                self.print(index, depth + 1, false)?;
                Ok(None)
            }
            Kind::GlobalVariableOnceFunction => {
                // printContext() prints nothing here; the variables' names do.
                self.write("one-time initialization function for ")?;
                let list = self.child(node, 1)?;
                self.print(list, depth + 1, false)?;
                Ok(None)
            }
            Kind::GlobalVariableOnceDeclList => {
                if self.children_len(node)? == 1 {
                    let only = self.child(node, 0)?;
                    self.print(only, depth + 1, false)?;
                } else {
                    self.write("(")?;
                    self.print_children(node, depth, Some(", "))?;
                    self.write(")")?;
                }
                Ok(None)
            }
            _ => Err(NotReadable),
        }
    }

    pub(super) fn print_abstract_storage(
        &mut self,
        node: Id,
        depth: usize,
        as_prefix_context: bool,
        extra_name: &str,
    ) -> P {
        match self.kind(node)? {
            Kind::Variable => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::WithColon,
                true,
                extra_name,
                -1,
                "",
            ),
            Kind::Subscript => self.print_entity(
                node,
                depth,
                as_prefix_context,
                TypePrinting::WithColon,
                false,
                extra_name,
                -1,
                "subscript",
            ),
            _ => Err(NotReadable),
        }
    }

    /// `NodePrinter::printEntity`: "<context>.<name>" or "<name> in <context>".
    #[allow(clippy::too_many_arguments)]
    pub(super) fn print_entity(
        &mut self,
        entity_node: Id,
        depth: usize,
        as_prefix_context: bool,
        type_printing_start: TypePrinting,
        has_name: bool,
        extra_name_start: &str,
        extra_index_start: i64,
        overwrite_name: &str,
    ) -> P {
        let mut entity = entity_node;
        let mut type_printing = type_printing_start;
        let mut generic_function_type_list = None;

        if self.kind(entity)? == Kind::BoundGenericFunction {
            generic_function_type_list = Some(self.child(entity, 1)?);
            entity = self.child(entity, 0)?;
        }

        let mut multi_word_name = extra_name_start.contains(' ');
        let local_name = has_name && {
            let name = self.child(entity, 1)?;
            self.kind(name)? == Kind::LocalDeclName
        };
        if local_name {
            multi_word_name = true;
        }

        if as_prefix_context && (type_printing != TypePrinting::NoType || multi_word_name) {
            return Ok(Some(entity));
        }

        let context = self.child(entity, 0)?;
        let mut postfix_context = if multi_word_name {
            Some(context)
        } else {
            let current_length = self.out.len();
            let postfix = self.print(context, depth + 1, true)?;
            if self.out.len() != current_length {
                self.write(".")?;
            }
            postfix
        };

        let mut extra_name = extra_name_start.to_string();
        let mut extra_index = extra_index_start;

        if has_name || !overwrite_name.is_empty() {
            if !extra_name.is_empty() && multi_word_name {
                self.write(&extra_name)?;
                if extra_index >= 0 {
                    self.write(&extra_index.to_string())?;
                }
                self.write(" of ")?;
                extra_name.clear();
                extra_index = -1;
            }

            let current_length = self.out.len();
            if !overwrite_name.is_empty() {
                self.write(overwrite_name)?;
            } else {
                let name = self.child(entity, 1)?;
                if self.kind(name)? != Kind::PrivateDeclName {
                    self.print(name, depth + 1, false)?;
                }
                if let Some(private_name) = self.child_if(entity, Kind::PrivateDeclName)? {
                    self.print(private_name, depth + 1, false)?;
                }
            }
            if self.out.len() != current_length && !extra_name.is_empty() {
                self.write(".")?;
            }
        }

        if !extra_name.is_empty() {
            self.write(&extra_name)?;
            if extra_index >= 0 {
                self.write(&extra_index.to_string())?;
            }
        }

        if type_printing != TypePrinting::NoType {
            let Some(type_holder) = self.child_if(entity, Kind::Type)? else {
                return Err(NotReadable);
            };
            let type_node = self.child(type_holder, 0)?;

            if type_printing == TypePrinting::FunctionStyle {
                let mut t = type_node;
                while self.kind(t)? == Kind::DependentGenericType {
                    let inner = self.child(t, 1)?;
                    t = self.child(inner, 0)?;
                }
                if !is_function_style_kind(self.kind(t)?) {
                    type_printing = TypePrinting::WithColon;
                }
            }

            // Entity types are not shown; a function-style entity's labels are.
            if type_printing == TypePrinting::FunctionStyle {
                if multi_word_name || self.need_space_before_type(type_node)? {
                    self.write(" ")?;
                }
                self.print_entity_type(entity, type_node, generic_function_type_list, depth)?;
            }
        }

        if !as_prefix_context {
            if let Some(context) = postfix_context {
                let entity_kind = self.kind(entity)?;
                if matches!(
                    entity_kind,
                    Kind::DefaultArgumentInitializer
                        | Kind::Initializer
                        | Kind::PropertyWrapperBackingInitializer
                        | Kind::PropertyWrappedFieldInitAccessor
                        | Kind::PropertyWrapperInitFromProjectedValue
                ) {
                    self.write(" of ")?;
                } else {
                    self.write(" in ")?;
                }
                self.print(context, depth + 1, false)?;
                postfix_context = None;
            }
        }

        Ok(postfix_context)
    }

    pub(super) fn print_entity_type(
        &mut self,
        entity: Id,
        type_start: Id,
        generic_function_type_list: Option<Id>,
        depth: usize,
    ) -> Res<()> {
        let mut type_node = type_start;
        let label_list = self.child_if(entity, Kind::LabelList)?;

        if label_list.is_some() || generic_function_type_list.is_some() {
            if let Some(list) = generic_function_type_list {
                self.write("<")?;
                self.print_children(list, depth, Some(", "))?;
                self.write(">")?;
            }
            if self.kind(type_node)? == Kind::DependentGenericType {
                if generic_function_type_list.is_none() {
                    let signature = self.child(type_node, 0)?;
                    self.print(signature, depth + 1, false)?;
                }
                let dependent_type = self.child(type_node, 1)?;
                if self.need_space_before_type(dependent_type)? {
                    self.write(" ")?;
                }
                type_node = self.child(dependent_type, 0)?;
            }
            self.print_function_type(label_list, type_node, depth)
        } else {
            self.print(type_node, depth + 1, false)?;
            Ok(())
        }
    }

    pub(super) fn print_function_type(
        &mut self,
        label_list: Option<Id>,
        node: Id,
        depth: usize,
    ) -> Res<()> {
        if self.children_len(node)? < 2 {
            return Err(NotReadable);
        }
        match self.kind(node)? {
            Kind::FunctionType | Kind::UncurriedFunctionType | Kind::NoEscapeFunctionType => {}
            Kind::AutoClosureType | Kind::EscapingAutoClosureType => {
                self.write("@autoclosure ")?;
            }
            Kind::ThinFunctionType => self.write("@convention(thin) ")?,
            Kind::CFunctionPointer => self.write("@convention(c) ")?,
            Kind::EscapingObjCBlock => self.write("@escaping @convention(block) ")?,
            Kind::ObjCBlock => self.write("@convention(block) ")?,
            _ => return Err(NotReadable),
        }

        let arg_index = self.children_len(node)? - 2;
        let mut start_index = 0;
        let mut is_sendable = false;
        let mut non_isolated_caller = None;

        if self.kind(self.child(node, start_index)?)? == Kind::SendingResultFunctionType {
            start_index += 1;
        }
        if self.kind(self.child(node, start_index)?)? == Kind::IsolatedAnyFunctionType {
            let found = self.child(node, start_index)?;
            self.print(found, depth + 1, false)?;
            start_index += 1;
        }
        if self.kind(self.child(node, start_index)?)? == Kind::NonIsolatedCallerFunctionType {
            non_isolated_caller = Some(self.child(node, start_index)?);
            start_index += 1;
        }
        if self.kind(self.child(node, start_index)?)? == Kind::GlobalActorFunctionType {
            let found = self.child(node, start_index)?;
            self.print(found, depth + 1, false)?;
            start_index += 1;
        }
        if matches!(
            self.kind(self.child(node, start_index)?)?,
            Kind::ThrowsAnnotation | Kind::TypedThrowsAnnotation
        ) {
            start_index += 1;
        }
        if self.kind(self.child(node, start_index)?)? == Kind::ConcurrentFunctionType {
            is_sendable = true;
        }
        if let Some(caller) = non_isolated_caller {
            self.print(caller, depth + 1, false)?;
        }
        if is_sendable {
            self.write("@Sendable ")?;
        }

        // Parameter types, async, throws and the result are not shown.
        let parameters = self.child(node, arg_index)?;
        self.print_function_parameters(label_list, parameters, depth)
    }

    pub(super) fn print_function_parameters(
        &mut self,
        label_list: Option<Id>,
        parameter_type: Id,
        _depth: usize,
    ) -> Res<()> {
        if self.kind(parameter_type)? != Kind::ArgumentTuple {
            return Err(NotReadable);
        }
        let holder = self.child(parameter_type, 0)?;
        let parameters = self.child(holder, 0)?;
        if self.kind(parameters)? != Kind::Tuple {
            self.write("(_:)")?;
            return Ok(());
        }

        let has_labels = match label_list {
            Some(list) => self.children_len(list)? > 0,
            None => false,
        };
        self.write("(")?;
        let params = self.node(parameters)?.children.clone();
        for (index, param) in params.into_iter().enumerate() {
            match label_list {
                Some(list) if has_labels => {
                    let label = self.child(list, index)?;
                    let text = if self.kind(label)? == Kind::Identifier {
                        self.text_of(label)?
                    } else {
                        "_"
                    };
                    self.write(&format!("{text}:"))?;
                }
                _ => match self.child_if(param, Kind::TupleElementName)? {
                    Some(name) => {
                        let text = self.text_of(name)?;
                        self.write(&format!("{text}:"))?;
                    }
                    None => self.write("_:")?,
                },
            }
        }
        self.write(")")
    }

    pub(super) fn print_with_parens(&mut self, type_node: Id, depth: usize) -> Res<()> {
        let needs_parens = !self.is_simple_type(type_node)?;
        if needs_parens {
            self.write("(")?;
        }
        self.print(type_node, depth + 1, false)?;
        if needs_parens {
            self.write(")")?;
        }
        Ok(())
    }

    pub(super) fn print_bound_generic(&mut self, node: Id, depth: usize) -> Res<()> {
        let count = self.children_len(node)?;
        if count < 2 {
            return Ok(());
        }
        let kind = self.kind(node)?;
        if count != 2 || kind == Kind::BoundGenericClass {
            return self.print_bound_generic_no_sugar(node, depth);
        }
        if kind == Kind::BoundGenericProtocol {
            let args = self.child(node, 1)?;
            self.print_children(args, depth, None)?;
            self.write(" as ")?;
            let protocol = self.child(node, 0)?;
            self.print(protocol, depth + 1, false)?;
            return Ok(());
        }

        let sugar = self.find_sugar(node)?;
        let type_args = self.child(node, 1)?;
        match sugar {
            Sugar::Optional | Sugar::ImplicitlyUnwrappedOptional => {
                let wrapped = self.child(type_args, 0)?;
                self.print_with_parens(wrapped, depth)?;
                self.write(if sugar == Sugar::Optional { "?" } else { "!" })?;
            }
            Sugar::Array => {
                self.write("[")?;
                let element = self.child(type_args, 0)?;
                self.print(element, depth + 1, false)?;
                self.write("]")?;
            }
            Sugar::Dictionary => {
                self.write("[")?;
                let key = self.child(type_args, 0)?;
                self.print(key, depth + 1, false)?;
                self.write(" : ")?;
                let value = self.child(type_args, 1)?;
                self.print(value, depth + 1, false)?;
                self.write("]")?;
            }
            Sugar::None => self.print_bound_generic_no_sugar(node, depth)?,
        }
        Ok(())
    }

    pub(super) fn print_bound_generic_no_sugar(&mut self, node: Id, depth: usize) -> Res<()> {
        let nominal = self.child(node, 0)?;
        self.print(nominal, depth + 1, false)?;
        self.write("<")?;
        let args = self.child(node, 1)?;
        self.print_children(args, depth, Some(", "))?;
        self.write(">")
    }

    /// Where clauses are not shown: the parameters, as `<A, B><A1>`.
    pub(super) fn print_generic_signature(&mut self, node: Id) -> Res<()> {
        self.write("<")?;
        let mut num_generic_params = 0;
        while num_generic_params < self.children_len(node)?
            && self.kind(self.child(node, num_generic_params)?)? == Kind::DependentGenericParamCount
        {
            num_generic_params += 1;
        }
        for depth in 0..num_generic_params {
            if depth != 0 {
                self.write("><")?;
            }
            let count = self.index_of(self.child(node, depth)?)?;
            let mut index: i64 = 0;
            while index < count {
                if index != 0 {
                    self.write(", ")?;
                }
                if index >= 128 {
                    self.write("...")?;
                    break;
                }
                self.write(&generic_parameter_name(
                    i64::try_from(depth).unwrap_or(i64::MAX),
                    index,
                ))?;
                index += 1;
            }
        }
        self.write(">")
    }

    pub(super) fn need_space_before_type(&self, type_node: Id) -> Res<bool> {
        Ok(match self.kind(type_node)? {
            Kind::Type => match self.node(type_node)?.children.first() {
                Some(child) => self.need_space_before_type(*child)?,
                None => true,
            },
            Kind::FunctionType
            | Kind::NoEscapeFunctionType
            | Kind::UncurriedFunctionType
            | Kind::DependentGenericType => false,
            _ => true,
        })
    }

    pub(super) fn is_simple_type(&self, node: Id) -> Res<bool> {
        Ok(match self.kind(node)? {
            Kind::Type => match self.node(node)?.children.first() {
                Some(child) => self.is_simple_type(*child)?,
                None => false,
            },
            Kind::ProtocolList => match self.node(node)?.children.first() {
                Some(list) => self.children_len(*list)? <= 1,
                None => true,
            },
            Kind::ProtocolListWithAnyObject => {
                let list = self
                    .node(node)?
                    .children
                    .first()
                    .and_then(|protocols| self.nodes.get(*protocols))
                    .and_then(|protocols| protocols.children.first())
                    .and_then(|list| self.nodes.get(*list));
                list.is_some_and(|list| list.children.is_empty())
            }
            kind => is_simple_type_kind(kind),
        })
    }

    pub(super) fn is_existential_type(&self, node: Id) -> Res<bool> {
        Ok(matches!(
            self.kind(node)?,
            Kind::ExistentialMetatype
                | Kind::ProtocolList
                | Kind::ProtocolListWithClass
                | Kind::ProtocolListWithAnyObject
        ))
    }

    pub(super) fn is_swift_module(&self, node: Option<Id>) -> bool {
        node.and_then(|id| self.nodes.get(id)).is_some_and(|node| {
            node.kind == Kind::Module && node.text.as_deref() == Some(STDLIB_NAME)
        })
    }

    pub(super) fn is_identifier(&self, node: Option<Id>, text: &str) -> bool {
        node.and_then(|id| self.nodes.get(id))
            .is_some_and(|node| node.kind == Kind::Identifier && node.text.as_deref() == Some(text))
    }

    /// `NodePrinter::findSugar`: Swift's Optional, Array and Dictionary.
    pub(super) fn find_sugar(&self, node: Id) -> Res<Sugar> {
        let found = self.node(node)?;
        if found.children.len() == 1 && found.kind == Kind::Type {
            return match found.children.first() {
                Some(child) => self.find_sugar(*child),
                None => Ok(Sugar::None),
            };
        }
        if found.children.len() != 2 {
            return Ok(Sugar::None);
        }
        if found.kind != Kind::BoundGenericEnum && found.kind != Kind::BoundGenericStructure {
            return Ok(Sugar::None);
        }
        let unbound_type = found
            .children
            .first()
            .and_then(|id| self.nodes.get(*id))
            .and_then(|node| node.children.first().copied());
        let type_args = found.children.get(1).copied();
        let (Some(unbound_type), Some(type_args)) = (unbound_type, type_args) else {
            return Ok(Sugar::None);
        };
        let unbound = self.node(unbound_type)?;
        let name = unbound.children.get(1).copied();
        let module = unbound.children.first().copied();
        let type_args_count = self.children_len(type_args)?;

        if found.kind == Kind::BoundGenericEnum {
            if self.is_identifier(name, "Optional")
                && type_args_count == 1
                && self.is_swift_module(module)
            {
                return Ok(Sugar::Optional);
            }
            if self.is_identifier(name, "ImplicitlyUnwrappedOptional")
                && type_args_count == 1
                && self.is_swift_module(module)
            {
                return Ok(Sugar::ImplicitlyUnwrappedOptional);
            }
            return Ok(Sugar::None);
        }
        if self.is_identifier(name, "Array") && type_args_count == 1 && self.is_swift_module(module)
        {
            return Ok(Sugar::Array);
        }
        if self.is_identifier(name, "Dictionary")
            && type_args_count == 2
            && self.is_swift_module(module)
        {
            return Ok(Sugar::Dictionary);
        }
        Ok(Sugar::None)
    }
}

/// What `findSugar` finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sugar {
    None,
    Optional,
    ImplicitlyUnwrappedOptional,
    Array,
    Dictionary,
}
