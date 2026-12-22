//! Swift demangler specialization, witness, entity, and generic signature parsers.

use super::*;

impl<'a> Demangler<'a> {
    pub(super) fn pop_protocol_conformance(&mut self) -> R {
        let generic_signature = self.pop_node_kind(Kind::DependentGenericSignature);
        let module = self.pop_module()?;
        let protocol = self.pop_protocol()?;
        let Some(type_node) = self.pop_node_kind(Kind::Type) else {
            // A property behavior's conformance: not read here.
            return Err(NotReadable);
        };
        let mut type_node = Some(type_node);
        if generic_signature.is_some() {
            let dependent = self.create_with_children(
                Kind::DependentGenericType,
                &[generic_signature, type_node],
            )?;
            type_node = self.create_type(dependent)?;
        }
        self.create_with_children(Kind::ProtocolConformance, &[type_node, protocol, module])
    }

    pub(super) fn demangle_thunk_or_specialization(&mut self) -> R {
        let c = self.next_char();
        match c {
            b'c' => {
                let entity = self.pop_node_if(is_entity);
                self.create_with_child(Kind::CurryThunk, entity)
            }
            b'j' => {
                let entity = self.pop_node_if(is_entity);
                self.create_with_child(Kind::DispatchThunk, entity)
            }
            b'o' => Ok(Some(self.create_node(Kind::ObjCAttribute)?)),
            b'O' => Ok(Some(self.create_node(Kind::NonObjCAttribute)?)),
            b'D' => Ok(Some(self.create_node(Kind::DynamicAttribute)?)),
            b'd' => Ok(Some(
                self.create_node(Kind::DirectMethodReferenceAttribute)?,
            )),
            b'a' => Ok(Some(self.create_node(Kind::PartialApplyObjCForwarder)?)),
            b'A' => Ok(Some(self.create_node(Kind::PartialApplyForwarder)?)),
            b'm' => Ok(Some(self.create_node(Kind::MergedFunction)?)),
            b'Y' | b'Q' => {
                let discriminator = self.demangle_index_as_node()?;
                let kind = if c == b'Q' {
                    Kind::AsyncAwaitResumePartialFunction
                } else {
                    Kind::AsyncSuspendResumePartialFunction
                };
                self.create_with_child(kind, discriminator)
            }
            b'W' => {
                let entity = self.pop_node_if(is_entity);
                let conformance = self.pop_protocol_conformance()?;
                self.create_with_children(Kind::ProtocolWitness, &[conformance, entity])
            }
            b'g' => self.demangle_generic_specialization(Kind::GenericSpecialization, None),
            b'G' => self
                .demangle_generic_specialization(Kind::GenericSpecializationNotReAbstracted, None),
            b'B' => self.demangle_generic_specialization(
                Kind::GenericSpecializationInResilienceDomain,
                None,
            ),
            b't' => self.demangle_generic_specialization_with_dropped_arguments(c),
            b's' => self
                .demangle_generic_specialization(Kind::GenericSpecializationPrespecialized, None),
            b'i' => self.demangle_generic_specialization(Kind::InlinedGenericFunction, None),
            b'p' | b'P' => {
                let kind = if c == b'p' {
                    Kind::GenericPartialSpecialization
                } else {
                    Kind::GenericPartialSpecializationNotReAbstracted
                };
                let specialization = self.demangle_spec_attributes(kind)?;
                let type_node = self.pop_node_kind(Kind::Type);
                let param = self.create_with_child(Kind::GenericSpecializationParam, type_node)?;
                Ok(self.add_child(specialization, param))
            }
            b'f' => self.demangle_function_specialization(),
            b'K' | b'k' => self.demangle_key_path_thunk_helper(c),
            // Reabstraction and other thunks, descriptors: not read here.
            _ => Err(NotReadable),
        }
    }

    pub(super) fn demangle_key_path_thunk_helper(&mut self, c: u8) -> R {
        let kind = if self.next_if("mu") {
            Kind::KeyPathUnappliedMethodThunkHelper
        } else if self.next_if("MA") {
            Kind::KeyPathAppliedMethodThunkHelper
        } else if c == b'K' {
            Kind::KeyPathGetterThunkHelper
        } else {
            Kind::KeyPathSetterThunkHelper
        };

        let is_serialized = self.next_if("q");
        let mut types: Vec<Id> = Vec::new();
        let mut node = self.pop_node();
        if node.and_then(|id| self.kind(id)) != Some(Kind::Type) {
            return Ok(None);
        }
        while let Some(found) = node {
            if self.kind(found) != Some(Kind::Type) {
                break;
            }
            types.push(found);
            node = self.pop_node();
        }
        let Some(node) = node else {
            return Ok(None);
        };

        let result = if self.kind(node) == Some(Kind::DependentGenericSignature) {
            let Some(declaration) = self.pop_node() else {
                return Ok(None);
            };
            self.create_with_children(kind, &[Some(declaration), Some(node)])?
        } else {
            self.create_with_child(kind, Some(node))?
        };
        let Some(result) = result else {
            return Ok(None);
        };
        for found in types.iter().rev() {
            self.push_child(result, *found);
        }
        if is_serialized {
            let serialized = self.create_node(Kind::IsSerialized)?;
            self.push_child(result, serialized);
        }
        Ok(Some(result))
    }

    pub(super) fn demangle_generic_specialization(&mut self, kind: Kind, dropped: Option<Id>) -> R {
        let Some(specialization) = self.demangle_spec_attributes(kind)? else {
            return Ok(None);
        };
        if let Some(dropped) = dropped {
            let arguments: Vec<Id> = self
                .nodes
                .get(dropped)
                .map(|node| node.children.clone())
                .unwrap_or_default();
            for argument in arguments {
                self.push_child(specialization, argument);
            }
        }
        let Some(type_list) = self.pop_type_list()? else {
            return Ok(None);
        };
        let types: Vec<Id> = self
            .nodes
            .get(type_list)
            .map(|node| node.children.clone())
            .unwrap_or_default();
        for type_node in types {
            if let Some(param) =
                self.create_with_child(Kind::GenericSpecializationParam, Some(type_node))?
            {
                self.push_child(specialization, param);
            }
        }
        Ok(Some(specialization))
    }

    pub(super) fn demangle_generic_specialization_with_dropped_arguments(&mut self, c: u8) -> R {
        self.push_back(c)?;
        let dropped = self.create_node(Kind::GenericSpecialization)?;
        while self.next_if("t") {
            let n = self.demangle_natural();
            let argument =
                self.create_index_node(Kind::DroppedArgument, if n < 0 { 0 } else { n + 1 })?;
            self.push_child(dropped, argument);
        }
        let kind = match self.next_char() {
            b'g' => Kind::GenericSpecialization,
            b'G' => Kind::GenericSpecializationNotReAbstracted,
            b'B' => Kind::GenericSpecializationInResilienceDomain,
            _ => return Ok(None),
        };
        self.demangle_generic_specialization(kind, Some(dropped))
    }

    pub(super) fn demangle_function_specialization(&mut self) -> R {
        let mut specialization =
            self.demangle_spec_attributes(Kind::FunctionSignatureSpecialization)?;
        if let Some(found) = specialization {
            if self.kind_of_child(found, 0) == Some(Kind::RepresentationChanged) {
                return Ok(specialization);
            }
        }
        while specialization.is_some() && !self.next_if("_") {
            let param =
                self.demangle_func_spec_param(Kind::FunctionSignatureSpecializationParam)?;
            specialization = self.add_child(specialization, param);
        }
        if !self.next_if("n") {
            let result =
                self.demangle_func_spec_param(Kind::FunctionSignatureSpecializationReturn)?;
            specialization = self.add_child(specialization, result);
        }
        let Some(specialization) = specialization else {
            return Ok(None);
        };

        // The parameters' identifiers and types, popped in reverse order.
        let count = self.children_len(specialization);
        for index in 0..count {
            let Some(param) = self.child_at(specialization, count - index - 1) else {
                continue;
            };
            if self.kind(param) != Some(Kind::FunctionSignatureSpecializationParam) {
                continue;
            }
            let fixed_children = self.children_len(param);
            let mut param_to_add = Some(param);
            for child_index in 0..fixed_children {
                let Some(kind_node) = self.child_at(param, fixed_children - child_index - 1) else {
                    continue;
                };
                if self.kind(kind_node) != Some(Kind::FunctionSignatureSpecializationParamKind) {
                    continue;
                }
                let param_kind = self.nodes.get(kind_node).and_then(|node| node.index);
                let Some(param_kind) = param_kind else {
                    continue;
                };
                if param_kind == SPEC_CLOSURE_PROP {
                    while let Some(type_node) = self.pop_node_kind(Kind::Type) {
                        param_to_add = self.add_child(param_to_add, Some(type_node));
                    }
                } else if param_kind == SPEC_CONSTANT_PROP_KEY_PATH {
                    let first = self.pop_node_kind(Kind::Type);
                    param_to_add = self.add_child(param_to_add, first);
                    let second = self.pop_node_kind(Kind::Type);
                    param_to_add = self.add_child(param_to_add, second);
                } else if param_kind == SPEC_CONSTANT_PROP_STRUCT {
                    let type_node = self.pop_node_kind(Kind::Type);
                    param_to_add = self.add_child(param_to_add, type_node);
                    continue;
                } else if param_kind != SPEC_CONSTANT_PROP_FUNCTION
                    && param_kind != SPEC_CONSTANT_PROP_GLOBAL
                    && param_kind != SPEC_CONSTANT_PROP_STRING
                {
                    continue;
                }
                let identifier = self.pop_node_kind(Kind::Identifier);
                param_to_add = self.add_child(param_to_add, identifier);
            }
            if param_to_add.is_none() {
                return Ok(None);
            }
            self.reverse_children(param, fixed_children);
        }
        Ok(Some(specialization))
    }

    pub(super) fn create_param_kind(&mut self, param: Id, value: i64) -> Res<Id> {
        let kind = self.create_index_node(Kind::FunctionSignatureSpecializationParamKind, value)?;
        self.push_child(param, kind);
        Ok(param)
    }

    pub(super) fn demangle_func_spec_param(&mut self, kind: Kind) -> R {
        let param = self.create_node(kind)?;
        match self.next_char() {
            b'n' => Ok(Some(param)),
            b'c' => Ok(Some(self.create_param_kind(param, SPEC_CLOSURE_PROP)?)),
            b'C' => {
                self.create_param_kind(param, SPEC_CLOSURE_PROP_PREVIOUS_ARG)?;
                let previous_argument_index = self.demangle_natural();
                if previous_argument_index < 0 {
                    return Ok(None);
                }
                let payload = self.create_index_node(
                    Kind::FunctionSignatureSpecializationParamPayload,
                    previous_argument_index,
                )?;
                self.push_child(param, payload);
                Ok(Some(param))
            }
            b'p' => loop {
                let c = self.next_char();
                match c {
                    b'S' => {
                        self.create_param_kind(param, SPEC_CONSTANT_PROP_STRUCT)?;
                    }
                    b'f' => {
                        self.create_param_kind(param, SPEC_CONSTANT_PROP_FUNCTION)?;
                    }
                    b'g' => {
                        self.create_param_kind(param, SPEC_CONSTANT_PROP_GLOBAL)?;
                    }
                    b'i' => {
                        if !self.add_func_spec_param_number(param, SPEC_CONSTANT_PROP_INTEGER)? {
                            return Ok(None);
                        }
                    }
                    b'd' => {
                        if !self.add_func_spec_param_number(param, SPEC_CONSTANT_PROP_FLOAT)? {
                            return Ok(None);
                        }
                    }
                    b's' => {
                        let encoding = match self.next_char() {
                            b'b' => "u8",
                            b'w' => "u16",
                            b'c' => "objc",
                            _ => return Ok(None),
                        };
                        self.create_param_kind(param, SPEC_CONSTANT_PROP_STRING)?;
                        let payload = self.create_text_node(
                            Kind::FunctionSignatureSpecializationParamPayload,
                            encoding,
                        )?;
                        self.push_child(param, payload);
                    }
                    b'k' => {
                        self.create_param_kind(param, SPEC_CONSTANT_PROP_KEY_PATH)?;
                    }
                    _ => {
                        self.push_back(c)?;
                        return Ok(Some(param));
                    }
                }
            },
            b'e' => {
                let mut value = SPEC_EXISTENTIAL_TO_GENERIC;
                if self.next_if("D") {
                    value |= SPEC_DEAD;
                }
                if self.next_if("G") {
                    value |= SPEC_OWNED_TO_GUARANTEED;
                }
                if self.next_if("O") {
                    value |= SPEC_GUARANTEED_TO_OWNED;
                }
                if self.next_if("X") {
                    value |= SPEC_SROA;
                }
                Ok(Some(self.create_param_kind(param, value)?))
            }
            b'd' => {
                let mut value = SPEC_DEAD;
                if self.next_if("G") {
                    value |= SPEC_OWNED_TO_GUARANTEED;
                }
                if self.next_if("O") {
                    value |= SPEC_GUARANTEED_TO_OWNED;
                }
                if self.next_if("X") {
                    value |= SPEC_SROA;
                }
                Ok(Some(self.create_param_kind(param, value)?))
            }
            b'g' => {
                let mut value = SPEC_OWNED_TO_GUARANTEED;
                if self.next_if("X") {
                    value |= SPEC_SROA;
                }
                Ok(Some(self.create_param_kind(param, value)?))
            }
            b'o' => {
                let mut value = SPEC_GUARANTEED_TO_OWNED;
                if self.next_if("X") {
                    value |= SPEC_SROA;
                }
                Ok(Some(self.create_param_kind(param, value)?))
            }
            b'x' => Ok(Some(self.create_param_kind(param, SPEC_SROA)?)),
            b'i' => Ok(Some(self.create_param_kind(param, SPEC_BOX_TO_VALUE)?)),
            b's' => Ok(Some(self.create_param_kind(param, SPEC_BOX_TO_STACK)?)),
            b'r' => Ok(Some(self.create_param_kind(param, SPEC_INOUT_TO_OUT)?)),
            // Escaping and differentiable closure propagation: not read here.
            _ => Err(NotReadable),
        }
    }

    pub(super) fn add_func_spec_param_number(&mut self, param: Id, kind: i64) -> Res<bool> {
        self.create_param_kind(param, kind)?;
        let mut digits = String::new();
        while is_digit(self.peek_char()) {
            digits.push(char::from(self.next_char()));
        }
        if digits.is_empty() {
            return Ok(false);
        }
        let payload = self.create_full(
            Kind::FunctionSignatureSpecializationParamPayload,
            Some(digits),
            None,
        )?;
        self.push_child(param, payload);
        Ok(true)
    }

    pub(super) fn demangle_spec_attributes(&mut self, kind: Kind) -> R {
        let is_serialized = self.next_if("q");
        let async_removed = self.next_if("a");
        let representation_changed = self.next_if("r");
        let pass_character = self.next_char();
        if !is_digit(pass_character) {
            return Ok(None);
        }
        let pass_id = i64::from(pass_character - b'0');
        if pass_id >= MAX_SPECIALIZATION_PASS {
            return Ok(None);
        }
        let specialization = self.create_node(kind)?;
        if is_serialized {
            let node = self.create_node(Kind::IsSerialized)?;
            self.push_child(specialization, node);
        }
        if async_removed {
            let node = self.create_node(Kind::AsyncRemoved)?;
            self.push_child(specialization, node);
        }
        if representation_changed {
            let node = self.create_node(Kind::RepresentationChanged)?;
            self.push_child(specialization, node);
        }
        let pass = self.create_index_node(Kind::SpecializationPassID, pass_id)?;
        self.push_child(specialization, pass);
        Ok(Some(specialization))
    }

    pub(super) fn demangle_witness(&mut self) -> R {
        match self.next_char() {
            b'O' => self.demangle_outlined_value_operation(),
            b'l' => {
                let conformance = self.pop_protocol_conformance()?;
                let type_node = self.pop_node_kind(Kind::Type);
                self.create_with_children(
                    Kind::LazyProtocolWitnessTableAccessor,
                    &[type_node, conformance],
                )
            }
            b'b' => {
                let protocol_type = self.pop_node_kind(Kind::Type);
                let conformance = self.pop_protocol_conformance()?;
                self.create_with_children(
                    Kind::BaseWitnessTableAccessor,
                    &[conformance, protocol_type],
                )
            }
            b'Z' => {
                let decl_list = self.create_node(Kind::GlobalVariableOnceDeclList)?;
                let mut variables: Vec<Id> = Vec::new();
                while self.pop_node_kind(Kind::FirstElementMarker).is_some() {
                    let Some(identifier) = self.pop_node_if(is_decl_name_kind) else {
                        return Ok(None);
                    };
                    variables.push(identifier);
                }
                for variable in variables.iter().rev() {
                    self.push_child(decl_list, *variable);
                }
                let Some(context) = self.pop_context()? else {
                    return Ok(None);
                };
                self.create_with_children(
                    Kind::GlobalVariableOnceFunction,
                    &[Some(context), Some(decl_list)],
                )
            }
            // Witness tables, field offsets and tokens are data, not code.
            _ => Err(NotReadable),
        }
    }

    pub(super) fn demangle_outlined_value_operation(&mut self) -> R {
        let kind = match self.next_char() {
            b'B' => Kind::OutlinedInitializeWithTakeNoValueWitness,
            b'C' => Kind::OutlinedInitializeWithCopyNoValueWitness,
            b'D' => Kind::OutlinedAssignWithTakeNoValueWitness,
            b'F' => Kind::OutlinedAssignWithCopyNoValueWitness,
            b'H' => Kind::OutlinedDestroyNoValueWitness,
            b'y' => Kind::OutlinedCopy,
            b'e' => Kind::OutlinedConsume,
            b'r' => Kind::OutlinedRetain,
            b's' => Kind::OutlinedRelease,
            b'b' => Kind::OutlinedInitializeWithTake,
            b'c' => Kind::OutlinedInitializeWithCopy,
            b'd' => Kind::OutlinedAssignWithTake,
            b'f' => Kind::OutlinedAssignWithCopy,
            b'h' => Kind::OutlinedDestroy,
            // Outlined enum operations: not read here.
            _ => return Err(NotReadable),
        };
        let generic_signature = self.pop_node_kind(Kind::DependentGenericSignature);
        if generic_signature.is_some() {
            let type_node = self.pop_node_kind(Kind::Type);
            return self.create_with_children(kind, &[type_node, generic_signature]);
        }
        let type_node = self.pop_node_kind(Kind::Type);
        self.create_with_child(kind, type_node)
    }

    pub(super) fn demangle_special_type(&mut self) -> R {
        match self.next_char() {
            b'E' => self.pop_function_type(Kind::NoEscapeFunctionType),
            b'A' => self.pop_function_type(Kind::EscapingAutoClosureType),
            b'f' => self.pop_function_type(Kind::ThinFunctionType),
            b'K' => self.pop_function_type(Kind::AutoClosureType),
            b'U' => self.pop_function_type(Kind::UncurriedFunctionType),
            b'L' => self.pop_function_type(Kind::EscapingObjCBlock),
            b'B' => self.pop_function_type(Kind::ObjCBlock),
            b'C' => self.pop_function_type(Kind::CFunctionPointer),
            b'o' => self.wrap_popped_type(Kind::Unowned),
            b'u' => self.wrap_popped_type(Kind::Unmanaged),
            b'w' => self.wrap_popped_type(Kind::Weak),
            b'D' => self.wrap_popped_type(Kind::DynamicSelf),
            b'M' => {
                let representation = self.demangle_metatype_representation()?;
                let type_node = self.pop_node_kind(Kind::Type);
                let metatype =
                    self.create_with_children(Kind::Metatype, &[representation, type_node])?;
                self.create_type(metatype)
            }
            b'm' => {
                let representation = self.demangle_metatype_representation()?;
                let type_node = self.pop_node_kind(Kind::Type);
                let metatype = self.create_with_children(
                    Kind::ExistentialMetatype,
                    &[representation, type_node],
                )?;
                self.create_type(metatype)
            }
            b'p' => self.wrap_popped_type(Kind::ExistentialMetatype),
            b'c' => {
                let superclass = self.pop_node_kind(Kind::Type);
                let protocols = self.demangle_protocol_list()?;
                let list = self
                    .create_with_children(Kind::ProtocolListWithClass, &[protocols, superclass])?;
                self.create_type(list)
            }
            b'l' => {
                let protocols = self.demangle_protocol_list()?;
                let list = self.create_with_child(Kind::ProtocolListWithAnyObject, protocols)?;
                self.create_type(list)
            }
            // SIL boxes, yields, shapes, sugar and the rest: not read here.
            _ => Err(NotReadable),
        }
    }

    /// `createType(createWithChild(kind, popNode(Type)))`.
    pub(super) fn wrap_popped_type(&mut self, kind: Kind) -> R {
        let type_node = self.pop_node_kind(Kind::Type);
        let wrapped = self.create_with_child(kind, type_node)?;
        self.create_type(wrapped)
    }

    pub(super) fn demangle_metatype_representation(&mut self) -> R {
        let text = match self.next_char() {
            b't' => "@thin",
            b'T' => "@thick",
            b'o' => "@objc_metatype",
            _ => return Ok(None),
        };
        Ok(Some(
            self.create_text_node(Kind::MetatypeRepresentation, text)?,
        ))
    }

    pub(super) fn demangle_type_annotation(&mut self) -> R {
        match self.next_char() {
            b'a' => Ok(Some(self.create_node(Kind::AsyncAnnotation)?)),
            b'A' => Ok(Some(self.create_node(Kind::IsolatedAnyFunctionType)?)),
            b'b' => Ok(Some(self.create_node(Kind::ConcurrentFunctionType)?)),
            b'c' => {
                let child = self.pop_type_and_get_child();
                self.create_with_child(Kind::GlobalActorFunctionType, child)
            }
            b'C' => Ok(Some(self.create_node(Kind::NonIsolatedCallerFunctionType)?)),
            b'i' => {
                let child = self.pop_type_and_get_child();
                let isolated = self.create_with_child(Kind::Isolated, child)?;
                self.create_type(isolated)
            }
            b'K' => {
                let child = self.pop_type_and_get_child();
                self.create_with_child(Kind::TypedThrowsAnnotation, child)
            }
            b'T' => Ok(Some(self.create_node(Kind::SendingResultFunctionType)?)),
            b'u' => {
                let child = self.pop_type_and_get_child();
                let sending = self.create_with_child(Kind::Sending, child)?;
                self.create_type(sending)
            }
            // Differentiability and compile-time values: not read here.
            _ => Err(NotReadable),
        }
    }

    pub(super) fn demangle_accessor(&mut self, child: Option<Id>) -> R {
        let kind = match self.next_char() {
            b'm' => Kind::MaterializeForSet,
            b's' => Kind::Setter,
            b'g' => Kind::Getter,
            b'G' => Kind::GlobalGetter,
            b'w' => Kind::WillSet,
            b'W' => Kind::DidSet,
            b'r' => Kind::ReadAccessor,
            b'M' => Kind::ModifyAccessor,
            b'i' => Kind::InitAccessor,
            b'a' => match self.next_char() {
                b'O' => Kind::OwningMutableAddressor,
                b'o' => Kind::NativeOwningMutableAddressor,
                b'P' => Kind::NativePinningMutableAddressor,
                b'u' => Kind::UnsafeMutableAddressor,
                _ => return Ok(None),
            },
            b'l' => match self.next_char() {
                b'O' => Kind::OwningAddressor,
                b'o' => Kind::NativeOwningAddressor,
                b'p' => Kind::NativePinningAddressor,
                b'u' => Kind::UnsafeAddressor,
                _ => return Ok(None),
            },
            // The variable or subscript itself.
            b'p' => return Ok(child),
            // The yielding and borrow accessors print differently by version.
            b'y' | b'x' | b'b' | b'z' => return Err(NotReadable),
            _ => return Ok(None),
        };
        self.create_with_child(kind, child)
    }

    pub(super) fn demangle_function_entity(&mut self) -> R {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Args {
            None,
            TypeAndMaybePrivateName,
            TypeAndIndex,
            Index,
        }
        let (args, kind) = match self.next_char() {
            b'D' => (Args::None, Kind::Deallocator),
            b'd' => (Args::None, Kind::Destructor),
            b'Z' => (Args::None, Kind::IsolatedDeallocator),
            b'E' => (Args::None, Kind::IVarDestroyer),
            b'e' => (Args::None, Kind::IVarInitializer),
            b'i' => (Args::None, Kind::Initializer),
            b'C' => (Args::TypeAndMaybePrivateName, Kind::Allocator),
            b'c' => (Args::TypeAndMaybePrivateName, Kind::Constructor),
            b'U' => (Args::TypeAndIndex, Kind::ExplicitClosure),
            b'u' => (Args::TypeAndIndex, Kind::ImplicitClosure),
            b'A' => (Args::Index, Kind::DefaultArgumentInitializer),
            b'P' => (Args::None, Kind::PropertyWrapperBackingInitializer),
            b'F' => (Args::None, Kind::PropertyWrappedFieldInitAccessor),
            b'W' => (Args::None, Kind::PropertyWrapperInitFromProjectedValue),
            // Macros and generic parameter declarations: not read here.
            _ => return Err(NotReadable),
        };

        let mut name_or_index = None;
        let mut param_type = None;
        let mut label_list = None;
        match args {
            Args::TypeAndMaybePrivateName => {
                name_or_index = self.pop_node_kind(Kind::PrivateDeclName);
                param_type = self.pop_node_kind(Kind::Type);
                label_list = self.pop_function_param_labels(param_type)?;
            }
            Args::TypeAndIndex => {
                name_or_index = self.demangle_index_as_node()?;
                param_type = self.pop_node_kind(Kind::Type);
            }
            Args::Index => {
                name_or_index = self.demangle_index_as_node()?;
            }
            Args::None => {}
        }

        let context = self.pop_context()?;
        let mut entity = self.create_with_child(kind, context)?;
        match args {
            Args::Index => {
                entity = self.add_child(entity, name_or_index);
            }
            Args::TypeAndMaybePrivateName => {
                self.add_child(entity, label_list);
                entity = self.add_child(entity, param_type);
                self.add_child(entity, name_or_index);
            }
            Args::TypeAndIndex => {
                entity = self.add_child(entity, name_or_index);
                entity = self.add_child(entity, param_type);
            }
            Args::None => {}
        }
        Ok(entity)
    }

    pub(super) fn demangle_entity(&mut self, kind: Kind) -> R {
        let type_node = self.pop_node_kind(Kind::Type);
        let label_list = self.pop_function_param_labels(type_node)?;
        let name = self.pop_node_if(is_decl_name_kind);
        let context = self.pop_context()?;
        match label_list {
            Some(_) => self.create_with_children(kind, &[context, name, label_list, type_node]),
            None => self.create_with_children(kind, &[context, name, type_node]),
        }
    }

    pub(super) fn demangle_subscript(&mut self) -> R {
        let private_name = self.pop_node_kind(Kind::PrivateDeclName);
        let type_node = self.pop_node_kind(Kind::Type);
        let label_list = self.pop_function_param_labels(type_node)?;
        let context = self.pop_context()?;
        if type_node.is_none() {
            return Ok(None);
        }
        let subscript = self.create_node(Kind::Subscript)?;
        let subscript = self.add_child(Some(subscript), context);
        self.add_child(subscript, label_list);
        let subscript = self.add_child(subscript, type_node);
        self.add_child(subscript, private_name);
        self.demangle_accessor(subscript)
    }

    pub(super) fn demangle_protocol_list(&mut self) -> R {
        let type_list = self.create_node(Kind::TypeList)?;
        let protocol_list = self.create_with_child(Kind::ProtocolList, Some(type_list))?;
        if self.pop_node_kind(Kind::EmptyList).is_none() {
            loop {
                let first_element = self.pop_node_kind(Kind::FirstElementMarker).is_some();
                let Some(protocol) = self.pop_protocol()? else {
                    return Ok(None);
                };
                self.push_child(type_list, protocol);
                if first_element {
                    break;
                }
            }
            self.reverse_children(type_list, 0);
        }
        Ok(protocol_list)
    }

    pub(super) fn demangle_generic_signature(&mut self, has_param_counts: bool) -> R {
        let signature = self.create_node(Kind::DependentGenericSignature)?;
        if has_param_counts {
            while !self.next_if("l") {
                let mut count = 0;
                if !self.next_if("z") {
                    count = self.demangle_index() + 1;
                }
                if count < 0 {
                    return Ok(None);
                }
                let count_node = self.create_index_node(Kind::DependentGenericParamCount, count)?;
                self.push_child(signature, count_node);
            }
        } else {
            let count_node = self.create_index_node(Kind::DependentGenericParamCount, 1)?;
            self.push_child(signature, count_node);
        }
        let num_counts = self.children_len(signature);
        while let Some(requirement) = self.pop_node_if(is_requirement_kind) {
            self.push_child(signature, requirement);
        }
        self.reverse_children(signature, num_counts);
        Ok(Some(signature))
    }

    pub(super) fn demangle_generic_requirement(&mut self) -> R {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum TypeKind {
            Generic,
            Assoc,
            CompoundAssoc,
            Substitution,
        }
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum ConstraintKind {
            Protocol,
            BaseClass,
            SameType,
            Layout,
            Inverse,
        }
        let mut inverse_kind = None;
        let c = self.next_char();
        let (constraint_kind, type_kind) = match c {
            b'c' => (ConstraintKind::BaseClass, TypeKind::Assoc),
            b'C' => (ConstraintKind::BaseClass, TypeKind::CompoundAssoc),
            b'b' => (ConstraintKind::BaseClass, TypeKind::Generic),
            b'B' => (ConstraintKind::BaseClass, TypeKind::Substitution),
            b't' => (ConstraintKind::SameType, TypeKind::Assoc),
            b'T' => (ConstraintKind::SameType, TypeKind::CompoundAssoc),
            b's' => (ConstraintKind::SameType, TypeKind::Generic),
            b'S' => (ConstraintKind::SameType, TypeKind::Substitution),
            b'm' => (ConstraintKind::Layout, TypeKind::Assoc),
            b'M' => (ConstraintKind::Layout, TypeKind::CompoundAssoc),
            b'l' => (ConstraintKind::Layout, TypeKind::Generic),
            b'L' => (ConstraintKind::Layout, TypeKind::Substitution),
            b'p' => (ConstraintKind::Protocol, TypeKind::Assoc),
            b'P' => (ConstraintKind::Protocol, TypeKind::CompoundAssoc),
            b'Q' => (ConstraintKind::Protocol, TypeKind::Substitution),
            b'i' | b'I' => {
                inverse_kind = self.demangle_index_as_node()?;
                if inverse_kind.is_none() {
                    return Ok(None);
                }
                (
                    ConstraintKind::Inverse,
                    if c == b'i' {
                        TypeKind::Generic
                    } else {
                        TypeKind::Substitution
                    },
                )
            }
            // Value and pack parameters, inverses on associated types.
            b'V' | b'v' | b'h' | b'j' | b'J' => return Err(NotReadable),
            _ => {
                self.push_back(c)?;
                (ConstraintKind::Protocol, TypeKind::Generic)
            }
        };

        let constrained_type = match type_kind {
            TypeKind::Generic => {
                let param = self.demangle_generic_param_index()?;
                self.create_type(param)?
            }
            TypeKind::Assoc => {
                let base = self.demangle_generic_param_index()?;
                let constrained = self.demangle_associated_type_simple(base)?;
                self.add_substitution(constrained);
                constrained
            }
            TypeKind::CompoundAssoc => {
                let base = self.demangle_generic_param_index()?;
                let constrained = self.demangle_associated_type_compound(base)?;
                self.add_substitution(constrained);
                constrained
            }
            TypeKind::Substitution => self.pop_node_kind(Kind::Type),
        };

        match constraint_kind {
            ConstraintKind::Protocol => {
                let protocol = self.pop_protocol()?;
                self.create_with_children(
                    Kind::DependentGenericConformanceRequirement,
                    &[constrained_type, protocol],
                )
            }
            ConstraintKind::Inverse => self.create_with_children(
                Kind::DependentGenericInverseConformanceRequirement,
                &[constrained_type, inverse_kind],
            ),
            ConstraintKind::BaseClass => {
                let base_class = self.pop_node_kind(Kind::Type);
                self.create_with_children(
                    Kind::DependentGenericConformanceRequirement,
                    &[constrained_type, base_class],
                )
            }
            ConstraintKind::SameType => {
                let same = self.pop_node_kind(Kind::Type);
                self.create_with_children(
                    Kind::DependentGenericSameTypeRequirement,
                    &[constrained_type, same],
                )
            }
            ConstraintKind::Layout => self.demangle_layout_requirement(constrained_type),
        }
    }

    pub(super) fn demangle_layout_requirement(&mut self, constrained_type: Option<Id>) -> R {
        let c = self.next_char();
        let mut size = None;
        let mut alignment = None;
        if matches!(c, b'U' | b'R' | b'N' | b'C' | b'D' | b'T' | b'B') {
            // A layout without a size.
        } else if c == b'E' || c == b'M' {
            size = self.demangle_index_as_node()?;
            if size.is_none() {
                return Ok(None);
            }
            alignment = self.demangle_index_as_node()?;
        } else if c == b'e' || c == b'm' || c == b'S' {
            size = self.demangle_index_as_node()?;
            if size.is_none() {
                return Ok(None);
            }
        } else {
            return Ok(None);
        }
        let name = char::from(c).to_string();
        let identifier = self.create_full(Kind::Identifier, Some(name), None)?;
        let requirement = self.create_with_children(
            Kind::DependentGenericLayoutRequirement,
            &[constrained_type, Some(identifier)],
        )?;
        if size.is_some() {
            self.add_child(requirement, size);
        }
        if alignment.is_some() {
            self.add_child(requirement, alignment);
        }
        Ok(requirement)
    }

    pub(super) fn demangle_generic_type(&mut self) -> R {
        let generic_signature = self.pop_node_kind(Kind::DependentGenericSignature);
        let type_node = self.pop_node_kind(Kind::Type);
        let dependent =
            self.create_with_children(Kind::DependentGenericType, &[generic_signature, type_node])?;
        self.create_type(dependent)
    }

    pub(super) fn demangle_value_witness(&mut self) -> R {
        let first = self.next_char();
        let second = self.next_char();
        if first == END || second == END {
            return Ok(None);
        }
        let Some(name) = value_witness(&[first, second]) else {
            return Ok(None);
        };
        let witness = self.create_text_node(Kind::ValueWitness, name)?;
        let type_node = self.pop_node_kind(Kind::Type);
        Ok(self.add_child(Some(witness), type_node))
    }

    // What a node is, read off the tree.

    /// A declaration, or a static one.
    pub(super) fn is_declaration(&self, node: Option<Id>) -> bool {
        let Some(node) = node else {
            return false;
        };
        match self.kind(node) {
            Some(Kind::Static) => self.is_declaration(self.child_at(node, 0)),
            Some(kind) => is_declaration_kind(kind),
            None => false,
        }
    }

    /// What a symbol may demangle to: code, one entity. Anything else - a bare type, "static"
    /// on a type, an identifier the real demangler would print glued on - reads as `None`.
    pub(super) fn is_code_symbol(&self, node: Id) -> bool {
        match self.kind(node) {
            Some(Kind::CurryThunk | Kind::DispatchThunk) => {
                self.is_declaration(self.child_at(node, 0))
            }
            Some(Kind::ProtocolWitness) => self.is_declaration(self.child_at(node, 1)),
            Some(
                Kind::KeyPathGetterThunkHelper
                | Kind::KeyPathSetterThunkHelper
                | Kind::KeyPathUnappliedMethodThunkHelper
                | Kind::KeyPathAppliedMethodThunkHelper,
            ) => self.is_declaration(self.child_at(node, 0)),
            Some(kind) => self.is_declaration(Some(node)) || is_generated_code_kind(kind),
            None => false,
        }
    }

    pub(super) fn is_protocol_node(&self, node: Option<Id>) -> bool {
        let Some(node) = node else {
            return false;
        };
        match self.kind(node) {
            Some(Kind::Type) => self.is_protocol_node(self.child_at(node, 0)),
            Some(Kind::Protocol) => true,
            _ => false,
        }
    }
}
