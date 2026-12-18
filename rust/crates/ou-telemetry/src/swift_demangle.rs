//! Swift symbol names, as a person reads them (#9922): Node's
//! `Common/Utils/Telemetry/SwiftDemangle.ts`.
//!
//! An iOS crash frame symbolicated against a dSYM names a raw Swift symbol:
//! `$s5MyApp18CartViewControllerC8checkoutyyF`. This turns it into what
//! `swift-demangle --simplified` prints: `CartViewController.checkout()`.
//!
//! A port of the Swift compiler's own demangler (`lib/Demangling/Demangler.cpp`, a postfix
//! stack machine with substitutions) and of its node printer (`lib/Demangling/NodePrinter.cpp`)
//! with `DemangleOptions::SimplifiedUIDemangleOptions()` fixed in, as Node ported them. Only the
//! part of the grammar app code produces is read, operator for operator: anything else - and any
//! input the real demangler would print as something other than one code entity - gives `None`,
//! so the caller shows the raw name. A wrong name is worse than none.
//!
//! The nodes live in an arena and are named by index: a node Node's demangler shares by
//! reference (a substitution, a node pushed again) is the same index here, so a child added to
//! it is added wherever it is used, as there. Pure, bounded work, and never panics.

/// The longest symbol read; a longer one is shown as it is.
const MAX_SYMBOL_LENGTH: usize = 4096;

/// Bounds on the work one symbol may cause.
const MAX_NODES: usize = 50000;
const MAX_STACK: usize = 4096;
const MAX_IDENTIFIER_LENGTH: usize = 4096;
const MAX_OUTPUT_LENGTH: usize = 4096;
const MAX_PRINT_STEPS: usize = 50000;

/// `NodePrinter::MaxDepth`: deeper trees print "<<too complex>>" there.
const MAX_PRINT_DEPTH: usize = 768;

/// How deep a tree may be to be printed where it was demangled. The printer recurses once a
/// level, up to [`MAX_PRINT_DEPTH`], and a build without optimizations takes some 2.7 KB of
/// stack a level: more than a thread's 2 MiB (tokio's workers', the test harness's) holds at
/// 768. Every symbol an app holds is far shallower; a deeper tree is printed on a thread of its
/// own ([`print_with_room`]).
const PRINTED_IN_PLACE_DEPTH: usize = 64;

/// The stack of the thread a deep tree is printed on: room for every level the printer reads,
/// many times over. Reserved, not used: a thread's stack takes memory only as it grows.
const DEEP_PRINT_STACK_SIZE: usize = 64 * 1024 * 1024;

/// `SubstitutionMerging::MaxRepeatCount`.
const MAX_REPEAT_COUNT: i64 = 2048;

/// `Demangler::MaxNumWords`.
const MAX_NUM_WORDS: usize = 26;

/// `MAX_SPECIALIZATION_PASS`.
const MAX_SPECIALIZATION_PASS: i64 = 10;

const INT_MAX: i64 = 2_147_483_647;

/// What a read that finds nothing returns (Node's `-1000`).
const NOTHING: i64 = -1000;

const STDLIB_NAME: &str = "Swift";
const MANGLING_MODULE_OBJC: &str = "__C";
const MANGLING_MODULE_CLANG_IMPORTER: &str = "__C_Synthesized";

/// The prefixes read: Swift 5 and later (`$s`), and Swift 4.2 / 5.0 (`$S`).
const MANGLING_PREFIXES: [&str; 4] = ["_$s", "$s", "_$S", "$S"];

/// The end of the text, where Node's demangler reads `""`. No mangling holds it.
const END: u8 = 0;

/// What a node is: Swift's own node kinds, named as its `DemangleNodes.def` names them, one of
/// which (`FunctionSignatureSpecializationParamKind`) ends in this enum's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
enum Kind {
    Allocator,
    ArgumentTuple,
    AsyncAnnotation,
    AsyncAwaitResumePartialFunction,
    AsyncRemoved,
    AsyncSuspendResumePartialFunction,
    AutoClosureType,
    BaseWitnessTableAccessor,
    BoundGenericClass,
    BoundGenericEnum,
    BoundGenericFunction,
    BoundGenericProtocol,
    BoundGenericStructure,
    BoundGenericTypeAlias,
    BuiltinTypeName,
    CFunctionPointer,
    Class,
    ConcurrentFunctionType,
    Constructor,
    CurryThunk,
    Deallocator,
    DefaultArgumentInitializer,
    DependentAssociatedTypeRef,
    DependentGenericConformanceRequirement,
    DependentGenericInverseConformanceRequirement,
    DependentGenericLayoutRequirement,
    DependentGenericParamCount,
    DependentGenericParamType,
    DependentGenericSameTypeRequirement,
    DependentGenericSignature,
    DependentGenericType,
    DependentMemberType,
    Destructor,
    DidSet,
    DirectMethodReferenceAttribute,
    DispatchThunk,
    DroppedArgument,
    DynamicAttribute,
    DynamicSelf,
    EmptyList,
    Enum,
    EscapingAutoClosureType,
    EscapingObjCBlock,
    ExistentialMetatype,
    ExplicitClosure,
    Extension,
    FirstElementMarker,
    Function,
    FunctionSignatureSpecialization,
    FunctionSignatureSpecializationParam,
    FunctionSignatureSpecializationParamKind,
    FunctionSignatureSpecializationParamPayload,
    FunctionSignatureSpecializationReturn,
    FunctionType,
    GenericPartialSpecialization,
    GenericPartialSpecializationNotReAbstracted,
    GenericSpecialization,
    GenericSpecializationInResilienceDomain,
    GenericSpecializationNotReAbstracted,
    GenericSpecializationParam,
    GenericSpecializationPrespecialized,
    Getter,
    Global,
    GlobalActorFunctionType,
    GlobalGetter,
    GlobalVariableOnceDeclList,
    GlobalVariableOnceFunction,
    IVarDestroyer,
    IVarInitializer,
    Identifier,
    ImplicitClosure,
    InOut,
    Index,
    InfixOperator,
    InitAccessor,
    Initializer,
    InlinedGenericFunction,
    IsSerialized,
    Isolated,
    IsolatedAnyFunctionType,
    IsolatedDeallocator,
    KeyPathAppliedMethodThunkHelper,
    KeyPathGetterThunkHelper,
    KeyPathSetterThunkHelper,
    KeyPathUnappliedMethodThunkHelper,
    LabelList,
    LazyProtocolWitnessTableAccessor,
    LocalDeclName,
    MaterializeForSet,
    MergedFunction,
    Metatype,
    MetatypeRepresentation,
    MethodLookupFunction,
    ModifyAccessor,
    Module,
    NativeOwningAddressor,
    NativeOwningMutableAddressor,
    NativePinningAddressor,
    NativePinningMutableAddressor,
    NoEscapeFunctionType,
    NonIsolatedCallerFunctionType,
    NonObjCAttribute,
    Number,
    ObjCAttribute,
    ObjCBlock,
    OpaqueReturnType,
    OpaqueReturnTypeIndex,
    OpaqueReturnTypeOf,
    OpaqueType,
    OutlinedAssignWithCopy,
    OutlinedAssignWithCopyNoValueWitness,
    OutlinedAssignWithTake,
    OutlinedAssignWithTakeNoValueWitness,
    OutlinedConsume,
    OutlinedCopy,
    OutlinedDestroy,
    OutlinedDestroyNoValueWitness,
    OutlinedInitializeWithCopy,
    OutlinedInitializeWithCopyNoValueWitness,
    OutlinedInitializeWithTake,
    OutlinedInitializeWithTakeNoValueWitness,
    OutlinedRelease,
    OutlinedRetain,
    Owned,
    OwningAddressor,
    OwningMutableAddressor,
    PartialApplyForwarder,
    PartialApplyObjCForwarder,
    PostfixOperator,
    PrefixOperator,
    PrivateDeclName,
    PropertyWrappedFieldInitAccessor,
    PropertyWrapperBackingInitializer,
    PropertyWrapperInitFromProjectedValue,
    Protocol,
    ProtocolConformance,
    ProtocolList,
    ProtocolListWithAnyObject,
    ProtocolListWithClass,
    ProtocolWitness,
    ReadAccessor,
    RepresentationChanged,
    ReturnType,
    Sending,
    SendingResultFunctionType,
    Setter,
    Shared,
    SpecializationPassID,
    Static,
    Structure,
    Subscript,
    Suffix,
    ThinFunctionType,
    ThrowsAnnotation,
    Tuple,
    TupleElement,
    TupleElementName,
    Type,
    TypeAlias,
    TypeList,
    TypeMetadataAccessFunction,
    TypeMetadataCompletionFunction,
    TypeMetadataInstantiationFunction,
    TypedThrowsAnnotation,
    UncurriedFunctionType,
    Unmanaged,
    Unowned,
    UnsafeAddressor,
    UnsafeMutableAddressor,
    ValueWitness,
    VariadicMarker,
    Variable,
    Weak,
    WillSet,
}

/// One node: what it is, its text or its index, and its children, by index in the arena.
#[derive(Debug, Clone)]
struct Node {
    kind: Kind,
    text: Option<String>,
    index: Option<i64>,
    children: Vec<Id>,
}

/// A node, by its place in the arena.
type Id = usize;

/// Where the input uses something this port does not read, or where the real demangler or
/// printer would not give one clean name (Node's `NotReadable`). The symbol then reads as
/// `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NotReadable;

type Res<T> = Result<T, NotReadable>;

fn is_digit(c: u8) -> bool {
    c.is_ascii_digit()
}

fn is_lower_letter(c: u8) -> bool {
    c.is_ascii_lowercase()
}

fn is_upper_letter(c: u8) -> bool {
    c.is_ascii_uppercase()
}

fn is_letter(c: u8) -> bool {
    is_lower_letter(c) || is_upper_letter(c)
}

/// `ManglingUtils.h`: where a substitution word starts.
fn is_word_start(c: u8) -> bool {
    c != END && !is_digit(c) && c != b'_'
}

/// `ManglingUtils.h`: where a substitution word ends.
fn is_word_end(c: u8, previous: u8) -> bool {
    if c == b'_' || c == END {
        return true;
    }
    !is_upper_letter(previous) && is_upper_letter(c)
}

fn is_context_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Allocator
            | Kind::Class
            | Kind::Constructor
            | Kind::Deallocator
            | Kind::DefaultArgumentInitializer
            | Kind::Destructor
            | Kind::DidSet
            | Kind::Enum
            | Kind::ExplicitClosure
            | Kind::Extension
            | Kind::Function
            | Kind::Getter
            | Kind::GlobalGetter
            | Kind::IVarInitializer
            | Kind::IVarDestroyer
            | Kind::ImplicitClosure
            | Kind::Initializer
            | Kind::InitAccessor
            | Kind::IsolatedDeallocator
            | Kind::MaterializeForSet
            | Kind::ModifyAccessor
            | Kind::Module
            | Kind::NativeOwningAddressor
            | Kind::NativeOwningMutableAddressor
            | Kind::NativePinningAddressor
            | Kind::NativePinningMutableAddressor
            | Kind::OwningAddressor
            | Kind::OwningMutableAddressor
            | Kind::PropertyWrapperBackingInitializer
            | Kind::PropertyWrappedFieldInitAccessor
            | Kind::PropertyWrapperInitFromProjectedValue
            | Kind::Protocol
            | Kind::ReadAccessor
            | Kind::Setter
            | Kind::Static
            | Kind::Structure
            | Kind::Subscript
            | Kind::TypeAlias
            | Kind::UnsafeAddressor
            | Kind::UnsafeMutableAddressor
            | Kind::Variable
            | Kind::WillSet
            | Kind::OpaqueReturnTypeOf
    )
}

fn is_decl_name_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Identifier
            | Kind::LocalDeclName
            | Kind::PrivateDeclName
            | Kind::PrefixOperator
            | Kind::PostfixOperator
            | Kind::InfixOperator
    )
}

fn is_any_generic_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Structure | Kind::Class | Kind::Enum | Kind::Protocol | Kind::TypeAlias
    )
}

fn is_requirement_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::DependentGenericSameTypeRequirement
            | Kind::DependentGenericLayoutRequirement
            | Kind::DependentGenericConformanceRequirement
            | Kind::DependentGenericInverseConformanceRequirement
    )
}

fn is_function_attr_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::FunctionSignatureSpecialization
            | Kind::GenericSpecialization
            | Kind::GenericSpecializationPrespecialized
            | Kind::InlinedGenericFunction
            | Kind::GenericSpecializationNotReAbstracted
            | Kind::GenericPartialSpecialization
            | Kind::GenericPartialSpecializationNotReAbstracted
            | Kind::GenericSpecializationInResilienceDomain
            | Kind::ObjCAttribute
            | Kind::NonObjCAttribute
            | Kind::DynamicAttribute
            | Kind::DirectMethodReferenceAttribute
            | Kind::PartialApplyForwarder
            | Kind::PartialApplyObjCForwarder
            | Kind::MergedFunction
            | Kind::AsyncAwaitResumePartialFunction
            | Kind::AsyncSuspendResumePartialFunction
    )
}

/// `Demangle::nodeConsumesGenericArgs`, the other way round.
fn is_non_consuming_generic_args_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Variable
            | Kind::Subscript
            | Kind::ImplicitClosure
            | Kind::ExplicitClosure
            | Kind::DefaultArgumentInitializer
            | Kind::Initializer
            | Kind::PropertyWrapperBackingInitializer
            | Kind::PropertyWrappedFieldInitAccessor
            | Kind::PropertyWrapperInitFromProjectedValue
            | Kind::Static
    )
}

/// The declarations a symbol names: functions, accessors, closures, ...
fn is_declaration_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Function
            | Kind::BoundGenericFunction
            | Kind::Variable
            | Kind::Subscript
            | Kind::Allocator
            | Kind::Constructor
            | Kind::Destructor
            | Kind::Deallocator
            | Kind::IsolatedDeallocator
            | Kind::IVarDestroyer
            | Kind::IVarInitializer
            | Kind::ExplicitClosure
            | Kind::ImplicitClosure
            | Kind::Initializer
            | Kind::DefaultArgumentInitializer
            | Kind::PropertyWrapperBackingInitializer
            | Kind::PropertyWrappedFieldInitAccessor
            | Kind::PropertyWrapperInitFromProjectedValue
            | Kind::Getter
            | Kind::Setter
            | Kind::MaterializeForSet
            | Kind::WillSet
            | Kind::DidSet
            | Kind::ReadAccessor
            | Kind::ModifyAccessor
            | Kind::InitAccessor
            | Kind::GlobalGetter
            | Kind::OwningMutableAddressor
            | Kind::NativeOwningMutableAddressor
            | Kind::NativePinningMutableAddressor
            | Kind::UnsafeMutableAddressor
            | Kind::OwningAddressor
            | Kind::NativeOwningAddressor
            | Kind::NativePinningAddressor
            | Kind::UnsafeAddressor
    )
}

/// The compiler-made functions a symbol may name, each about a type.
fn is_generated_code_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::MethodLookupFunction
            | Kind::BaseWitnessTableAccessor
            | Kind::TypeMetadataAccessFunction
            | Kind::TypeMetadataCompletionFunction
            | Kind::TypeMetadataInstantiationFunction
            | Kind::ValueWitness
            | Kind::GlobalVariableOnceFunction
            | Kind::LazyProtocolWitnessTableAccessor
            | Kind::OutlinedCopy
            | Kind::OutlinedConsume
            | Kind::OutlinedRetain
            | Kind::OutlinedRelease
            | Kind::OutlinedInitializeWithTake
            | Kind::OutlinedInitializeWithTakeNoValueWitness
            | Kind::OutlinedInitializeWithCopy
            | Kind::OutlinedInitializeWithCopyNoValueWitness
            | Kind::OutlinedAssignWithTake
            | Kind::OutlinedAssignWithTakeNoValueWitness
            | Kind::OutlinedAssignWithCopy
            | Kind::OutlinedAssignWithCopyNoValueWitness
            | Kind::OutlinedDestroy
            | Kind::OutlinedDestroyNoValueWitness
    )
}

fn is_entity(kind: Kind) -> bool {
    kind == Kind::Type || is_context_kind(kind)
}

/// `StandardTypesMangling.def`: `S` + letter.
fn standard_type(c: u8) -> Option<(Kind, &'static str)> {
    Some(match c {
        b'A' => (Kind::Structure, "AutoreleasingUnsafeMutablePointer"),
        b'a' => (Kind::Structure, "Array"),
        b'b' => (Kind::Structure, "Bool"),
        b'D' => (Kind::Structure, "Dictionary"),
        b'd' => (Kind::Structure, "Double"),
        b'f' => (Kind::Structure, "Float"),
        b'h' => (Kind::Structure, "Set"),
        b'I' => (Kind::Structure, "DefaultIndices"),
        b'i' => (Kind::Structure, "Int"),
        b'J' => (Kind::Structure, "Character"),
        b'N' => (Kind::Structure, "ClosedRange"),
        b'n' => (Kind::Structure, "Range"),
        b'O' => (Kind::Structure, "ObjectIdentifier"),
        b'P' => (Kind::Structure, "UnsafePointer"),
        b'p' => (Kind::Structure, "UnsafeMutablePointer"),
        b'R' => (Kind::Structure, "UnsafeBufferPointer"),
        b'r' => (Kind::Structure, "UnsafeMutableBufferPointer"),
        b'S' => (Kind::Structure, "String"),
        b's' => (Kind::Structure, "Substring"),
        b'u' => (Kind::Structure, "UInt"),
        b'V' => (Kind::Structure, "UnsafeRawPointer"),
        b'v' => (Kind::Structure, "UnsafeMutableRawPointer"),
        b'W' => (Kind::Structure, "UnsafeRawBufferPointer"),
        b'w' => (Kind::Structure, "UnsafeMutableRawBufferPointer"),
        b'q' => (Kind::Enum, "Optional"),
        b'B' => (Kind::Protocol, "BinaryFloatingPoint"),
        b'E' => (Kind::Protocol, "Encodable"),
        b'e' => (Kind::Protocol, "Decodable"),
        b'F' => (Kind::Protocol, "FloatingPoint"),
        b'G' => (Kind::Protocol, "RandomNumberGenerator"),
        b'H' => (Kind::Protocol, "Hashable"),
        b'j' => (Kind::Protocol, "Numeric"),
        b'K' => (Kind::Protocol, "BidirectionalCollection"),
        b'k' => (Kind::Protocol, "RandomAccessCollection"),
        b'L' => (Kind::Protocol, "Comparable"),
        b'l' => (Kind::Protocol, "Collection"),
        b'M' => (Kind::Protocol, "MutableCollection"),
        b'm' => (Kind::Protocol, "RangeReplaceableCollection"),
        b'Q' => (Kind::Protocol, "Equatable"),
        b'T' => (Kind::Protocol, "Sequence"),
        b't' => (Kind::Protocol, "IteratorProtocol"),
        b'U' => (Kind::Protocol, "UnsignedInteger"),
        b'X' => (Kind::Protocol, "RangeExpression"),
        b'x' => (Kind::Protocol, "Strideable"),
        b'Y' => (Kind::Protocol, "RawRepresentable"),
        b'y' => (Kind::Protocol, "StringProtocol"),
        b'Z' => (Kind::Protocol, "SignedInteger"),
        b'z' => (Kind::Protocol, "BinaryInteger"),
        _ => return None,
    })
}

/// `StandardTypesMangling.def`: `Sc` + letter, for `_Concurrency`.
fn concurrency_type(c: u8) -> Option<(Kind, &'static str)> {
    Some(match c {
        b'A' => (Kind::Protocol, "Actor"),
        b'C' => (Kind::Structure, "CheckedContinuation"),
        b'c' => (Kind::Structure, "UnsafeContinuation"),
        b'E' => (Kind::Structure, "CancellationError"),
        b'e' => (Kind::Structure, "UnownedSerialExecutor"),
        b'F' => (Kind::Protocol, "Executor"),
        b'f' => (Kind::Protocol, "SerialExecutor"),
        b'G' => (Kind::Structure, "TaskGroup"),
        b'g' => (Kind::Structure, "ThrowingTaskGroup"),
        b'h' => (Kind::Protocol, "TaskExecutor"),
        b'I' => (Kind::Protocol, "AsyncIteratorProtocol"),
        b'i' => (Kind::Protocol, "AsyncSequence"),
        b'J' => (Kind::Structure, "UnownedJob"),
        b'M' => (Kind::Class, "MainActor"),
        b'P' => (Kind::Structure, "TaskPriority"),
        b'S' => (Kind::Structure, "AsyncStream"),
        b's' => (Kind::Structure, "AsyncThrowingStream"),
        b'T' => (Kind::Structure, "Task"),
        b't' => (Kind::Structure, "UnsafeCurrentTask"),
        _ => return None,
    })
}

/// Builtin types named by one letter (`Strings.h`).
fn builtin_type_name(c: u8) -> Option<&'static str> {
    Some(match c {
        b'A' => "Builtin.ImplicitActor",
        b'b' => "Builtin.BridgeObject",
        b'B' => "Builtin.UnsafeValueBuffer",
        b'e' => "Builtin.Executor",
        b'I' => "Builtin.IntLiteral",
        b'O' => "Builtin.UnknownObject",
        b'o' => "Builtin.NativeObject",
        b'p' => "Builtin.RawPointer",
        b'j' => "Builtin.Job",
        b'D' => "Builtin.DefaultActorStorage",
        b'd' => "Builtin.NonDefaultDistributedActorStorage",
        b'c' => "Builtin.RawUnsafeContinuation",
        b't' => "Builtin.SILToken",
        b'w' => "Builtin.Word",
        b'P' => "Builtin.PackIndex",
        _ => return None,
    })
}

/// `ValueWitnessMangling.def`, with the names `NodePrinter` prints.
fn value_witness(code: &[u8]) -> Option<&'static str> {
    Some(match code {
        b"al" => "allocateBuffer",
        b"ca" => "assignWithCopy",
        b"ta" => "assignWithTake",
        b"de" => "deallocateBuffer",
        b"xx" => "destroy",
        b"XX" => "destroyBuffer",
        b"Xx" => "destroyArray",
        b"CP" => "initializeBufferWithCopyOfBuffer",
        b"Cp" => "initializeBufferWithCopy",
        b"cp" => "initializeWithCopy",
        b"Tk" => "initializeBufferWithTake",
        b"tk" => "initializeWithTake",
        b"pr" => "projectBuffer",
        b"TK" => "initializeBufferWithTakeOfBuffer",
        b"Cc" => "initializeArrayWithCopy",
        b"Tt" => "initializeArrayWithTakeFrontToBack",
        b"tT" => "initializeArrayWithTakeBackToFront",
        b"xs" => "storeExtraInhabitant",
        b"xg" => "getExtraInhabitantIndex",
        b"ug" => "getEnumTag",
        b"up" => "destructiveProjectEnumData",
        b"ui" => "destructiveInjectEnumTag",
        b"et" => "getEnumTagSinglePayload",
        b"st" => "storeEnumTagSinglePayload",
        _ => return None,
    })
}

// `FunctionSigSpecializationParamKind`.
const SPEC_CONSTANT_PROP_FUNCTION: i64 = 0;
const SPEC_CONSTANT_PROP_GLOBAL: i64 = 1;
const SPEC_CONSTANT_PROP_INTEGER: i64 = 2;
const SPEC_CONSTANT_PROP_FLOAT: i64 = 3;
const SPEC_CONSTANT_PROP_STRING: i64 = 4;
const SPEC_CLOSURE_PROP: i64 = 5;
const SPEC_BOX_TO_VALUE: i64 = 6;
const SPEC_BOX_TO_STACK: i64 = 7;
const SPEC_INOUT_TO_OUT: i64 = 8;
const SPEC_CONSTANT_PROP_KEY_PATH: i64 = 9;
const SPEC_CONSTANT_PROP_STRUCT: i64 = 10;
const SPEC_CLOSURE_PROP_PREVIOUS_ARG: i64 = 11;
const SPEC_DEAD: i64 = 1 << 6;
const SPEC_OWNED_TO_GUARANTEED: i64 = 1 << 7;
const SPEC_SROA: i64 = 1 << 8;
const SPEC_GUARANTEED_TO_OWNED: i64 = 1 << 9;
const SPEC_EXISTENTIAL_TO_GENERIC: i64 = 1 << 10;

/// `Demangler.cpp`, the subset app code produces.
struct Demangler<'a> {
    text: &'a [u8],
    pos: usize,
    nodes: Vec<Node>,
    node_stack: Vec<Id>,
    substitutions: Vec<Id>,
    words: Vec<String>,
}

type R = Res<Option<Id>>;

impl<'a> Demangler<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text: text.as_bytes(),
            pos: 0,
            nodes: Vec::new(),
            node_stack: Vec::new(),
            substitutions: Vec::new(),
            words: Vec::new(),
        }
    }

    // The arena.

    fn kind(&self, id: Id) -> Option<Kind> {
        self.nodes.get(id).map(|node| node.kind)
    }

    fn children_len(&self, id: Id) -> usize {
        self.nodes.get(id).map_or(0, |node| node.children.len())
    }

    fn child_at(&self, id: Id, index: usize) -> Option<Id> {
        self.nodes
            .get(id)
            .and_then(|node| node.children.get(index).copied())
    }

    fn kind_of_child(&self, id: Id, index: usize) -> Option<Kind> {
        self.child_at(id, index).and_then(|child| self.kind(child))
    }

    fn text_of(&self, id: Id) -> Option<&str> {
        self.nodes.get(id).and_then(|node| node.text.as_deref())
    }

    fn push_child(&mut self, parent: Id, child: Id) {
        if let Some(node) = self.nodes.get_mut(parent) {
            node.children.push(child);
        }
    }

    /// `Demangler::demangleSymbol`, for a name whose prefix is already known.
    fn demangle_symbol(&mut self, prefix_length: usize) -> Res<Id> {
        self.pos = prefix_length;

        while self.pos < self.text.len() {
            let Some(node) = self.demangle_operator()? else {
                return Err(NotReadable);
            };
            self.push_node(node)?;
        }

        let top_level = self.create_node(Kind::Global)?;

        // An unmangled suffix (".resume.0", ".cold.1") is not printed.
        self.pop_node_kind(Kind::Suffix);

        let mut parent = top_level;

        while let Some(attribute) = self.pop_node_if(is_function_attr_kind) {
            self.push_child(parent, attribute);
            if matches!(
                self.kind(attribute),
                Some(Kind::PartialApplyForwarder | Kind::PartialApplyObjCForwarder)
            ) {
                parent = attribute;
            }
        }

        // The real demangler adds every node left on the stack, and prints them one after
        // another. One code entity is a name; anything else is not.
        if self.node_stack.len() != 1 {
            return Err(NotReadable);
        }
        let entity = self.node_stack[0];
        if !self.is_code_symbol(entity) {
            return Err(NotReadable);
        }
        self.push_child(parent, entity);
        Ok(top_level)
    }

    // Reading the text.

    fn peek_char(&self) -> u8 {
        self.text.get(self.pos).copied().unwrap_or(END)
    }

    fn next_char(&mut self) -> u8 {
        match self.text.get(self.pos) {
            Some(c) => {
                self.pos += 1;
                *c
            }
            None => END,
        }
    }

    fn next_if(&mut self, s: &str) -> bool {
        let wanted = s.as_bytes();
        if self
            .text
            .get(self.pos..)
            .is_some_and(|rest| rest.starts_with(wanted))
        {
            self.pos += wanted.len();
            true
        } else {
            false
        }
    }

    /// `Demangler::pushBack`. After a read past the end it would step back onto the last
    /// character and read it again, which is not a mangling.
    fn push_back(&mut self, c: u8) -> Res<()> {
        if c == END || self.pos == 0 {
            return Err(NotReadable);
        }
        self.pos -= 1;
        Ok(())
    }

    // Nodes.

    fn create_full(&mut self, kind: Kind, text: Option<String>, index: Option<i64>) -> Res<Id> {
        if self.nodes.len() >= MAX_NODES {
            return Err(NotReadable);
        }
        self.nodes.push(Node {
            kind,
            text,
            index,
            children: Vec::new(),
        });
        Ok(self.nodes.len() - 1)
    }

    fn create_node(&mut self, kind: Kind) -> Res<Id> {
        self.create_full(kind, None, None)
    }

    fn create_text_node(&mut self, kind: Kind, text: &str) -> Res<Id> {
        self.create_full(kind, Some(text.to_string()), None)
    }

    fn create_index_node(&mut self, kind: Kind, index: i64) -> Res<Id> {
        self.create_full(kind, None, Some(index))
    }

    fn create_with_child(&mut self, kind: Kind, child: Option<Id>) -> R {
        let Some(child) = child else {
            return Ok(None);
        };
        let node = self.create_node(kind)?;
        self.push_child(node, child);
        Ok(Some(node))
    }

    fn create_with_children(&mut self, kind: Kind, children: &[Option<Id>]) -> R {
        if children.iter().any(Option::is_none) {
            return Ok(None);
        }
        let node = self.create_node(kind)?;
        for child in children.iter().flatten() {
            self.push_child(node, *child);
        }
        Ok(Some(node))
    }

    fn create_type(&mut self, child: Option<Id>) -> R {
        self.create_with_child(Kind::Type, child)
    }

    fn add_child(&mut self, parent: Option<Id>, child: Option<Id>) -> Option<Id> {
        let (parent, child) = (parent?, child?);
        self.push_child(parent, child);
        Some(parent)
    }

    fn change_kind(&mut self, node: Option<Id>, kind: Kind) -> R {
        let Some(node) = node else {
            return Ok(None);
        };
        let (text, index, children) = match self.nodes.get(node) {
            Some(found) => (found.text.clone(), found.index, found.children.clone()),
            None => return Ok(None),
        };
        let changed = self.create_full(kind, text, index)?;
        if let Some(changed_node) = self.nodes.get_mut(changed) {
            changed_node.children = children;
        }
        Ok(Some(changed))
    }

    fn reverse_children(&mut self, node: Id, starting_at: usize) {
        if let Some(found) = self.nodes.get_mut(node) {
            if starting_at < found.children.len() {
                found.children[starting_at..].reverse();
            }
        }
    }

    // The node stack.

    fn push_node(&mut self, node: Id) -> Res<()> {
        if self.node_stack.len() >= MAX_STACK {
            return Err(NotReadable);
        }
        self.node_stack.push(node);
        Ok(())
    }

    fn pop_node(&mut self) -> Option<Id> {
        self.node_stack.pop()
    }

    fn pop_node_kind(&mut self, kind: Kind) -> Option<Id> {
        let top = *self.node_stack.last()?;
        if self.kind(top) != Some(kind) {
            return None;
        }
        self.pop_node()
    }

    fn pop_node_if(&mut self, predicate: fn(Kind) -> bool) -> Option<Id> {
        let top = *self.node_stack.last()?;
        if !self.kind(top).is_some_and(predicate) {
            return None;
        }
        self.pop_node()
    }

    fn add_substitution(&mut self, node: Option<Id>) {
        if let Some(node) = node {
            self.substitutions.push(node);
        }
    }

    // Numbers.

    fn demangle_natural(&mut self) -> i64 {
        if !is_digit(self.peek_char()) {
            return NOTHING;
        }
        let mut num: i64 = 0;
        loop {
            let c = self.peek_char();
            if !is_digit(c) {
                return num;
            }
            num = 10 * num + i64::from(c - b'0');
            if num > INT_MAX {
                return NOTHING;
            }
            self.next_char();
        }
    }

    fn demangle_index(&mut self) -> i64 {
        if self.next_if("_") {
            return 0;
        }
        let num = self.demangle_natural();
        if (0..INT_MAX).contains(&num) && self.next_if("_") {
            return num + 1;
        }
        NOTHING
    }

    fn demangle_index_as_node(&mut self) -> R {
        let index = self.demangle_index();
        if index >= 0 {
            return Ok(Some(self.create_index_node(Kind::Number, index)?));
        }
        Ok(None)
    }

    /// `Demangler::demangleOperator`.
    fn demangle_operator(&mut self) -> R {
        let c = self.next_char();
        match c {
            b'A' => self.demangle_multi_substitutions(),
            b'B' => self.demangle_builtin_type(),
            b'C' => self.demangle_any_generic_type(Kind::Class),
            b'E' => self.demangle_extension_context(),
            b'F' => self.demangle_plain_function(),
            b'G' => self.demangle_bound_generic_type(),
            b'K' => Ok(Some(self.create_node(Kind::ThrowsAnnotation)?)),
            b'L' => self.demangle_local_identifier(),
            b'M' => self.demangle_metatype(),
            b'O' => self.demangle_any_generic_type(Kind::Enum),
            b'P' => self.demangle_any_generic_type(Kind::Protocol),
            b'Q' => self.demangle_archetype(),
            b'R' => self.demangle_generic_requirement(),
            b'S' => self.demangle_standard_substitution(),
            b'T' => self.demangle_thunk_or_specialization(),
            b'V' => self.demangle_any_generic_type(Kind::Structure),
            b'W' => self.demangle_witness(),
            b'X' => self.demangle_special_type(),
            b'Y' => self.demangle_type_annotation(),
            b'Z' => {
                let entity = self.pop_node_if(is_entity);
                self.create_with_child(Kind::Static, entity)
            }
            b'a' => self.demangle_any_generic_type(Kind::TypeAlias),
            b'c' => self.pop_function_type(Kind::FunctionType),
            b'd' => Ok(Some(self.create_node(Kind::VariadicMarker)?)),
            b'f' => self.demangle_function_entity(),
            b'h' => {
                let child = self.pop_type_and_get_child();
                let shared = self.create_with_child(Kind::Shared, child)?;
                self.create_type(shared)
            }
            b'i' => self.demangle_subscript(),
            b'l' => self.demangle_generic_signature(false),
            b'm' => {
                let type_node = self.pop_node_kind(Kind::Type);
                let metatype = self.create_with_child(Kind::Metatype, type_node)?;
                self.create_type(metatype)
            }
            b'n' => {
                let child = self.pop_type_and_get_child();
                let owned = self.create_with_child(Kind::Owned, child)?;
                self.create_type(owned)
            }
            b'o' => self.demangle_operator_identifier(),
            b'p' => {
                let list = self.demangle_protocol_list()?;
                self.create_type(list)
            }
            b'q' => {
                let param = self.demangle_generic_param_index()?;
                self.create_type(param)
            }
            b'r' => self.demangle_generic_signature(true),
            b's' => Ok(Some(self.create_text_node(Kind::Module, STDLIB_NAME)?)),
            b't' => self.pop_tuple(),
            b'u' => self.demangle_generic_type(),
            b'v' => {
                let entity = self.demangle_entity(Kind::Variable)?;
                self.demangle_accessor(entity)
            }
            b'w' => self.demangle_value_witness(),
            b'x' => {
                let param = self.get_dependent_generic_param_type(0, 0)?;
                self.create_type(param)
            }
            b'y' => Ok(Some(self.create_node(Kind::EmptyList)?)),
            b'z' => {
                let child = self.pop_type_and_get_child();
                let in_out = self.create_with_child(Kind::InOut, child)?;
                self.create_type(in_out)
            }
            b'_' => Ok(Some(self.create_node(Kind::FirstElementMarker)?)),
            b'.' => {
                self.push_back(c)?;
                Ok(Some(self.create_suffix()?))
            }
            _ => {
                if !is_digit(c) {
                    // D, H, I, N, g, $ and the symbolic references: not read here.
                    return Err(NotReadable);
                }
                self.push_back(c)?;
                self.demangle_identifier()
            }
        }
    }

    fn create_suffix(&mut self) -> Res<Id> {
        let suffix =
            String::from_utf8_lossy(self.text.get(self.pos..).unwrap_or_default()).into_owned();
        self.pos = self.text.len();
        self.create_full(Kind::Suffix, Some(suffix), None)
    }

    // Substitutions.

    fn demangle_multi_substitutions(&mut self) -> R {
        let mut repeat_count: i64 = -1;
        loop {
            let c = self.next_char();
            if c == END {
                return Ok(None);
            }
            if is_lower_letter(c) {
                let Some(node) =
                    self.push_multi_substitutions(repeat_count, usize::from(c - b'a'))?
                else {
                    return Ok(None);
                };
                self.push_node(node)?;
                repeat_count = -1;
                continue;
            }
            if is_upper_letter(c) {
                return self.push_multi_substitutions(repeat_count, usize::from(c - b'A'));
            }
            if c == b'_' {
                let index = repeat_count + 27;
                return Ok(usize::try_from(index)
                    .ok()
                    .and_then(|index| self.substitutions.get(index).copied()));
            }
            self.push_back(c)?;
            repeat_count = self.demangle_natural();
            if repeat_count < 0 {
                return Ok(None);
            }
        }
    }

    fn push_multi_substitutions(&mut self, repeat_count: i64, substitution_index: usize) -> R {
        let Some(node) = self.substitutions.get(substitution_index).copied() else {
            return Ok(None);
        };
        if repeat_count > MAX_REPEAT_COUNT {
            return Ok(None);
        }
        let mut count = repeat_count;
        while count > 1 {
            count -= 1;
            self.push_node(node)?;
        }
        Ok(Some(node))
    }

    fn create_swift_type(&mut self, kind: Kind, name: &str) -> R {
        let module = self.create_text_node(Kind::Module, STDLIB_NAME)?;
        let identifier = self.create_text_node(Kind::Identifier, name)?;
        let nominal = self.create_with_children(kind, &[Some(module), Some(identifier)])?;
        self.create_type(nominal)
    }

    fn demangle_standard_substitution(&mut self) -> R {
        let c = self.next_char();
        match c {
            b'o' => Ok(Some(
                self.create_text_node(Kind::Module, MANGLING_MODULE_OBJC)?,
            )),
            b'C' => Ok(Some(
                self.create_text_node(Kind::Module, MANGLING_MODULE_CLANG_IMPORTER)?,
            )),
            b'g' => {
                let optional = self.create_swift_type(Kind::Enum, "Optional")?;
                let wrapped = self.pop_node_kind(Kind::Type);
                let type_list = self.create_with_child(Kind::TypeList, wrapped)?;
                let bound =
                    self.create_with_children(Kind::BoundGenericEnum, &[optional, type_list])?;
                let optional_type = self.create_type(bound)?;
                self.add_substitution(optional_type);
                Ok(optional_type)
            }
            _ => {
                self.push_back(c)?;
                let mut repeat_count = self.demangle_natural();
                if repeat_count > MAX_REPEAT_COUNT {
                    return Ok(None);
                }
                let second_level = self.next_if("c");
                let letter = self.next_char();
                let Some(node) = self.create_standard_substitution(letter, second_level)? else {
                    return Ok(None);
                };
                while repeat_count > 1 {
                    repeat_count -= 1;
                    self.push_node(node)?;
                }
                Ok(Some(node))
            }
        }
    }

    fn create_standard_substitution(&mut self, c: u8, second_level: bool) -> R {
        let entry = if second_level {
            concurrency_type(c)
        } else {
            standard_type(c)
        };
        let Some((kind, name)) = entry else {
            return Ok(None);
        };
        self.create_swift_type(kind, name)
    }

    // Identifiers.

    fn demangle_identifier(&mut self) -> R {
        let mut has_word_substitutions = false;
        let first = self.peek_char();
        if !is_digit(first) {
            return Ok(None);
        }
        if first == b'0' {
            self.next_char();
            if self.peek_char() == b'0' {
                // Punycode: not read here.
                return Err(NotReadable);
            }
            has_word_substitutions = true;
        }

        let mut identifier = String::new();
        loop {
            while has_word_substitutions && is_letter(self.peek_char()) {
                let c = self.next_char();
                let word_index = if is_lower_letter(c) {
                    usize::from(c - b'a')
                } else {
                    has_word_substitutions = false;
                    usize::from(c - b'A')
                };
                let Some(word) = self.words.get(word_index) else {
                    return Ok(None);
                };
                identifier.push_str(word);
                if identifier.len() > MAX_IDENTIFIER_LENGTH {
                    return Err(NotReadable);
                }
            }

            if self.next_if("0") {
                break;
            }

            let num_chars = self.demangle_natural();
            if num_chars <= 0 {
                return Ok(None);
            }
            let Ok(num_chars) = usize::try_from(num_chars) else {
                return Ok(None);
            };
            if self.pos + num_chars > self.text.len() {
                return Ok(None);
            }
            let slice: Vec<u8> = self.text[self.pos..self.pos + num_chars].to_vec();
            identifier.push_str(&String::from_utf8_lossy(&slice));
            if identifier.len() > MAX_IDENTIFIER_LENGTH {
                return Err(NotReadable);
            }

            // The words a later identifier may refer to, as the mangler found them.
            let mut word_start: Option<usize> = None;
            for index in 0..=slice.len() {
                let c = slice.get(index).copied().unwrap_or(END);
                if let Some(start) = word_start {
                    let previous = index
                        .checked_sub(1)
                        .and_then(|before| slice.get(before).copied())
                        .unwrap_or(END);
                    if is_word_end(c, previous) {
                        if index - start >= 2 && self.words.len() < MAX_NUM_WORDS {
                            self.words
                                .push(String::from_utf8_lossy(&slice[start..index]).into_owned());
                        }
                        word_start = None;
                    }
                }
                if word_start.is_none() && is_word_start(c) {
                    word_start = Some(index);
                }
            }

            self.pos += num_chars;
            if !has_word_substitutions {
                break;
            }
        }

        if identifier.is_empty() {
            return Ok(None);
        }
        let node = self.create_full(Kind::Identifier, Some(identifier), None)?;
        self.add_substitution(Some(node));
        Ok(Some(node))
    }

    fn demangle_operator_identifier(&mut self) -> R {
        let Some(identifier) = self.pop_node_kind(Kind::Identifier) else {
            return Ok(None);
        };
        const TABLE: &[u8] = b"& @/= >    <*!|+?%-~   ^ .";
        let mut operator_text = String::new();
        for c in self.text_of(identifier).unwrap_or_default().bytes() {
            if !is_lower_letter(c) {
                return Ok(None);
            }
            let op = TABLE.get(usize::from(c - b'a')).copied().unwrap_or(b' ');
            if op == b' ' {
                return Ok(None);
            }
            operator_text.push(char::from(op));
        }
        let kind = match self.next_char() {
            b'i' => Kind::InfixOperator,
            b'p' => Kind::PrefixOperator,
            b'P' => Kind::PostfixOperator,
            _ => return Ok(None),
        };
        Ok(Some(self.create_full(kind, Some(operator_text), None)?))
    }

    fn demangle_local_identifier(&mut self) -> R {
        if self.next_if("L") {
            let discriminator = self.pop_node_kind(Kind::Identifier);
            let name = self.pop_node_if(is_decl_name_kind);
            return self.create_with_children(Kind::PrivateDeclName, &[discriminator, name]);
        }
        if self.next_if("l") {
            let discriminator = self.pop_node_kind(Kind::Identifier);
            return self.create_with_child(Kind::PrivateDeclName, discriminator);
        }
        let c = self.peek_char();
        if (b'a'..=b'j').contains(&c) || (b'A'..=b'J').contains(&c) {
            // A related entity of an imported declaration: not read here.
            return Err(NotReadable);
        }
        let discriminator = self.demangle_index_as_node()?;
        let name = self.pop_node_if(is_decl_name_kind);
        self.create_with_children(Kind::LocalDeclName, &[discriminator, name])
    }

    // Contexts.

    fn pop_module(&mut self) -> R {
        if let Some(identifier) = self.pop_node_kind(Kind::Identifier) {
            return self.change_kind(Some(identifier), Kind::Module);
        }
        Ok(self.pop_node_kind(Kind::Module))
    }

    fn pop_context(&mut self) -> R {
        if let Some(module) = self.pop_module()? {
            return Ok(Some(module));
        }
        if let Some(type_node) = self.pop_node_kind(Kind::Type) {
            if self.children_len(type_node) != 1 {
                return Ok(None);
            }
            let Some(child) = self.child_at(type_node, 0) else {
                return Ok(None);
            };
            if !self.kind(child).is_some_and(is_context_kind) {
                return Ok(None);
            }
            return Ok(Some(child));
        }
        Ok(self.pop_node_if(is_context_kind))
    }

    fn pop_type_and_get_child(&mut self) -> Option<Id> {
        let type_node = self.pop_node_kind(Kind::Type)?;
        if self.children_len(type_node) != 1 {
            return None;
        }
        self.child_at(type_node, 0)
    }

    fn pop_type_and_get_any_generic(&mut self) -> Option<Id> {
        let child = self.pop_type_and_get_child()?;
        if self.kind(child).is_some_and(is_any_generic_kind) {
            return Some(child);
        }
        None
    }

    // Types.

    fn demangle_builtin_type(&mut self) -> R {
        const MAX_TYPE_SIZE: i64 = 4096;
        let c = self.next_char();
        if let Some(named) = builtin_type_name(c) {
            let name = self.create_text_node(Kind::BuiltinTypeName, named)?;
            return self.create_type(Some(name));
        }
        let type_node = match c {
            b'f' => {
                let size = self.demangle_index() - 1;
                if size <= 0 || size > MAX_TYPE_SIZE {
                    return Ok(None);
                }
                self.create_full(
                    Kind::BuiltinTypeName,
                    Some(format!("Builtin.FPIEEE{size}")),
                    None,
                )?
            }
            b'i' => {
                let size = self.demangle_index() - 1;
                if size <= 0 || size > MAX_TYPE_SIZE {
                    return Ok(None);
                }
                self.create_full(
                    Kind::BuiltinTypeName,
                    Some(format!("Builtin.Int{size}")),
                    None,
                )?
            }
            b'v' => {
                let elements = self.demangle_index() - 1;
                if elements <= 0 || elements > MAX_TYPE_SIZE {
                    return Ok(None);
                }
                let Some(element_type) = self.pop_type_and_get_child() else {
                    return Ok(None);
                };
                let element_text = self.text_of(element_type).unwrap_or_default().to_string();
                if self.kind(element_type) != Some(Kind::BuiltinTypeName)
                    || !element_text.starts_with("Builtin.")
                {
                    return Ok(None);
                }
                let element_name = element_text.get(8..).unwrap_or_default().to_string();
                self.create_full(
                    Kind::BuiltinTypeName,
                    Some(format!("Builtin.Vec{elements}x{element_name}")),
                    None,
                )?
            }
            // Fixed arrays, borrows and the tuple type: not read here.
            _ => return Err(NotReadable),
        };
        self.create_type(Some(type_node))
    }

    fn demangle_any_generic_type(&mut self, kind: Kind) -> R {
        let name = self.pop_node_if(is_decl_name_kind);
        let context = self.pop_context()?;
        let nominal = self.create_with_children(kind, &[context, name])?;
        let type_node = self.create_type(nominal)?;
        self.add_substitution(type_node);
        Ok(type_node)
    }

    fn demangle_extension_context(&mut self) -> R {
        let generic_signature = self.pop_node_kind(Kind::DependentGenericSignature);
        let module = self.pop_module()?;
        let type_node = self.pop_type_and_get_any_generic();
        let mut extension = self.create_with_children(Kind::Extension, &[module, type_node])?;
        if generic_signature.is_some() {
            extension = self.add_child(extension, generic_signature);
        }
        Ok(extension)
    }

    /// The opaque return type nodes a declaration's type holds are, in the real demangler,
    /// given the declaration's mangled name; it is never printed, so it is left out here.
    fn demangle_plain_function(&mut self) -> R {
        let generic_signature = self.pop_node_kind(Kind::DependentGenericSignature);
        let mut type_node = self.pop_function_type(Kind::FunctionType)?;
        let label_list = self.pop_function_param_labels(type_node)?;
        if generic_signature.is_some() {
            let dependent = self.create_with_children(
                Kind::DependentGenericType,
                &[generic_signature, type_node],
            )?;
            type_node = self.create_type(dependent)?;
        }
        let name = self.pop_node_if(is_decl_name_kind);
        let context = self.pop_context()?;
        match label_list {
            Some(_) => {
                self.create_with_children(Kind::Function, &[context, name, label_list, type_node])
            }
            None => self.create_with_children(Kind::Function, &[context, name, type_node]),
        }
    }

    fn pop_function_type(&mut self, kind: Kind) -> R {
        let function_type = self.create_node(kind)?;
        let mut function_type = Some(function_type);

        let sending = self.pop_node_kind(Kind::SendingResultFunctionType);
        self.add_child(function_type, sending);
        let isolation = self.pop_node_if(|kind| {
            matches!(
                kind,
                Kind::GlobalActorFunctionType
                    | Kind::IsolatedAnyFunctionType
                    | Kind::NonIsolatedCallerFunctionType
            )
        });
        self.add_child(function_type, isolation);
        let throws = self.pop_node_if(|kind| {
            matches!(kind, Kind::ThrowsAnnotation | Kind::TypedThrowsAnnotation)
        });
        self.add_child(function_type, throws);
        let concurrent = self.pop_node_kind(Kind::ConcurrentFunctionType);
        self.add_child(function_type, concurrent);
        let async_annotation = self.pop_node_kind(Kind::AsyncAnnotation);
        self.add_child(function_type, async_annotation);

        let arguments = self.pop_function_params(Kind::ArgumentTuple)?;
        function_type = self.add_child(function_type, arguments);
        let result = self.pop_function_params(Kind::ReturnType)?;
        function_type = self.add_child(function_type, result);

        self.create_type(function_type)
    }

    fn pop_function_params(&mut self, kind: Kind) -> R {
        let params_type = if self.pop_node_kind(Kind::EmptyList).is_some() {
            let tuple = self.create_node(Kind::Tuple)?;
            self.create_type(Some(tuple))?
        } else {
            self.pop_node_kind(Kind::Type)
        };
        self.create_with_child(kind, params_type)
    }

    fn pop_function_param_labels(&mut self, type_node: Option<Id>) -> R {
        if self.pop_node_kind(Kind::EmptyList).is_some() {
            return Ok(Some(self.create_node(Kind::LabelList)?));
        }
        let Some(type_node) = type_node else {
            return Ok(None);
        };
        if self.kind(type_node) != Some(Kind::Type) {
            return Ok(None);
        }

        let mut function_type = self.child_at(type_node, 0);
        if function_type.and_then(|id| self.kind(id)) == Some(Kind::DependentGenericType) {
            function_type = function_type
                .and_then(|id| self.child_at(id, 1))
                .and_then(|id| self.child_at(id, 0));
        }
        let Some(function_type) = function_type else {
            return Ok(None);
        };
        if !matches!(
            self.kind(function_type),
            Some(Kind::FunctionType | Kind::NoEscapeFunctionType)
        ) {
            return Ok(None);
        }

        let mut first_child_index = 0;
        for skipped in [
            Kind::SendingResultFunctionType,
            Kind::GlobalActorFunctionType,
            Kind::IsolatedAnyFunctionType,
            Kind::NonIsolatedCallerFunctionType,
        ] {
            if self.kind_of_child(function_type, first_child_index) == Some(skipped) {
                first_child_index += 1;
            }
        }
        if matches!(
            self.kind_of_child(function_type, first_child_index),
            Some(Kind::ThrowsAnnotation | Kind::TypedThrowsAnnotation)
        ) {
            first_child_index += 1;
        }
        if self.kind_of_child(function_type, first_child_index)
            == Some(Kind::ConcurrentFunctionType)
        {
            first_child_index += 1;
        }
        if self.kind_of_child(function_type, first_child_index) == Some(Kind::AsyncAnnotation) {
            first_child_index += 1;
        }

        let Some(parameter_type) = self.child_at(function_type, first_child_index) else {
            return Err(NotReadable);
        };
        if self.kind(parameter_type) != Some(Kind::ArgumentTuple) {
            return Err(NotReadable);
        }
        let Some(params) = self
            .child_at(parameter_type, 0)
            .and_then(|id| self.child_at(id, 0))
        else {
            return Err(NotReadable);
        };
        let num_params = if self.kind(params) == Some(Kind::Tuple) {
            self.children_len(params)
        } else {
            1
        };
        if num_params == 0 {
            return Ok(None);
        }

        let label_list = self.create_node(Kind::LabelList)?;
        let mut has_labels = false;
        for _ in 0..num_params {
            let Some(label) = self.pop_node() else {
                return Ok(None);
            };
            let label_kind = self.kind(label);
            if label_kind != Some(Kind::Identifier) && label_kind != Some(Kind::FirstElementMarker)
            {
                return Ok(None);
            }
            self.push_child(label_list, label);
            has_labels = has_labels || label_kind != Some(Kind::FirstElementMarker);
        }
        if !has_labels {
            return Ok(Some(self.create_node(Kind::LabelList)?));
        }
        self.reverse_children(label_list, 0);
        Ok(Some(label_list))
    }

    fn pop_tuple(&mut self) -> R {
        let root = self.create_node(Kind::Tuple)?;
        if self.pop_node_kind(Kind::EmptyList).is_none() {
            loop {
                let first_element = self.pop_node_kind(Kind::FirstElementMarker).is_some();
                let element = self.create_node(Kind::TupleElement)?;
                let variadic = self.pop_node_kind(Kind::VariadicMarker);
                self.add_child(Some(element), variadic);
                if let Some(identifier) = self.pop_node_kind(Kind::Identifier) {
                    let text = self.text_of(identifier).unwrap_or_default().to_string();
                    let name = self.create_full(Kind::TupleElementName, Some(text), None)?;
                    self.push_child(element, name);
                }
                let Some(type_node) = self.pop_node_kind(Kind::Type) else {
                    return Ok(None);
                };
                self.push_child(element, type_node);
                self.push_child(root, element);
                if first_element {
                    break;
                }
            }
            self.reverse_children(root, 0);
        }
        self.create_type(Some(root))
    }

    fn pop_type_list(&mut self) -> R {
        let root = self.create_node(Kind::TypeList)?;
        if self.pop_node_kind(Kind::EmptyList).is_none() {
            loop {
                let first_element = self.pop_node_kind(Kind::FirstElementMarker).is_some();
                let Some(type_node) = self.pop_node_kind(Kind::Type) else {
                    return Ok(None);
                };
                self.push_child(root, type_node);
                if first_element {
                    break;
                }
            }
            self.reverse_children(root, 0);
        }
        Ok(Some(root))
    }

    fn pop_protocol(&mut self) -> R {
        if let Some(type_node) = self.pop_node_kind(Kind::Type) {
            if self.children_len(type_node) < 1 {
                return Ok(None);
            }
            if !self.is_protocol_node(Some(type_node)) {
                return Ok(None);
            }
            return Ok(Some(type_node));
        }
        let name = self.pop_node_if(is_decl_name_kind);
        let context = self.pop_context()?;
        let protocol = self.create_with_children(Kind::Protocol, &[context, name])?;
        self.create_type(protocol)
    }

    fn demangle_bound_generics(&mut self, type_lists: &mut Vec<Id>) -> Res<bool> {
        loop {
            let type_list = self.create_node(Kind::TypeList)?;
            type_lists.push(type_list);
            while let Some(type_node) = self.pop_node_kind(Kind::Type) {
                self.push_child(type_list, type_node);
            }
            self.reverse_children(type_list, 0);
            if self.pop_node_kind(Kind::EmptyList).is_some() {
                break;
            }
            if self.pop_node_kind(Kind::FirstElementMarker).is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn demangle_bound_generic_type(&mut self) -> R {
        let mut type_lists: Vec<Id> = Vec::new();
        if !self.demangle_bound_generics(&mut type_lists)? {
            return Ok(None);
        }
        let Some(nominal) = self.pop_type_and_get_any_generic() else {
            return Ok(None);
        };
        let Some(bound) = self.demangle_bound_generic_args(Some(nominal), &type_lists, 0)? else {
            return Ok(None);
        };
        let type_node = self.create_type(Some(bound))?;
        self.add_substitution(type_node);
        Ok(type_node)
    }

    fn demangle_bound_generic_args(
        &mut self,
        nominal_node: Option<Id>,
        type_lists: &[Id],
        type_list_index_start: usize,
    ) -> R {
        let Some(mut nominal) = nominal_node else {
            return Ok(None);
        };
        let mut type_list_index = type_list_index_start;
        if type_list_index >= type_lists.len() {
            return Ok(None);
        }
        if self.children_len(nominal) == 0 {
            return Ok(None);
        }
        let Some(context) = self.child_at(nominal, 0) else {
            return Ok(None);
        };
        let Some(nominal_kind) = self.kind(nominal) else {
            return Ok(None);
        };
        let consumes_generic_args = !is_non_consuming_generic_args_kind(nominal_kind);
        let args = type_lists[type_list_index];
        if consumes_generic_args {
            type_list_index += 1;
        }

        if type_list_index < type_lists.len() {
            let bound_parent = if self.kind(context) == Some(Kind::Extension) {
                let extended = self.child_at(context, 1);
                let bound =
                    self.demangle_bound_generic_args(extended, type_lists, type_list_index)?;
                let module = self.child_at(context, 0);
                let bound_parent = self.create_with_children(Kind::Extension, &[module, bound])?;
                if self.children_len(context) == 3 {
                    let signature = self.child_at(context, 2);
                    self.add_child(bound_parent, signature);
                }
                bound_parent
            } else {
                self.demangle_bound_generic_args(Some(context), type_lists, type_list_index)?
            };

            let Some(new_nominal) = self.create_with_child(nominal_kind, bound_parent)? else {
                return Ok(None);
            };
            for index in 1..self.children_len(nominal) {
                let child = self.child_at(nominal, index);
                self.add_child(Some(new_nominal), child);
            }
            nominal = new_nominal;
        }

        if !consumes_generic_args {
            return Ok(Some(nominal));
        }
        if self.children_len(args) == 0 {
            return Ok(Some(nominal));
        }

        let kind = match self.kind(nominal) {
            Some(Kind::Class) => Kind::BoundGenericClass,
            Some(Kind::Structure) => Kind::BoundGenericStructure,
            Some(Kind::Enum) => Kind::BoundGenericEnum,
            Some(Kind::Protocol) => Kind::BoundGenericProtocol,
            Some(Kind::TypeAlias) => Kind::BoundGenericTypeAlias,
            Some(Kind::Function | Kind::Constructor) => {
                return self.create_with_children(
                    Kind::BoundGenericFunction,
                    &[Some(nominal), Some(args)],
                );
            }
            _ => return Ok(None),
        };
        let nominal_type = self.create_type(Some(nominal))?;
        self.create_with_children(kind, &[nominal_type, Some(args)])
    }

    fn demangle_metatype(&mut self) -> R {
        let kind = match self.next_char() {
            b'a' => Kind::TypeMetadataAccessFunction,
            b'i' => Kind::TypeMetadataInstantiationFunction,
            b'r' => Kind::TypeMetadataCompletionFunction,
            b'u' => Kind::MethodLookupFunction,
            // Metadata records and descriptors are data, not code.
            _ => return Err(NotReadable),
        };
        let type_node = self.pop_node_kind(Kind::Type);
        self.create_with_child(kind, type_node)
    }

    fn demangle_archetype(&mut self) -> R {
        match self.next_char() {
            b'O' => {
                let defining_context = self.pop_context()?;
                self.create_with_child(Kind::OpaqueReturnTypeOf, defining_context)
            }
            b'o' => {
                let index = self.demangle_index();
                if index < 0 {
                    return Err(NotReadable);
                }
                let mut bound_generic_args: Vec<Id> = Vec::new();
                if !self.demangle_bound_generics(&mut bound_generic_args)? {
                    return Ok(None);
                }
                let Some(name) = self.pop_node() else {
                    return Ok(None);
                };
                let index_node = self.create_index_node(Kind::Index, index)?;
                let opaque =
                    self.create_with_children(Kind::OpaqueType, &[Some(name), Some(index_node)])?;
                let bound_generics = self.create_node(Kind::TypeList)?;
                for arg in bound_generic_args.iter().rev() {
                    self.push_child(bound_generics, *arg);
                }
                self.add_child(opaque, Some(bound_generics));
                let opaque_type = self.create_type(opaque)?;
                self.add_substitution(opaque_type);
                Ok(opaque_type)
            }
            b'r' => {
                let opaque = self.create_node(Kind::OpaqueReturnType)?;
                self.create_type(Some(opaque))
            }
            b'R' => {
                let ordinal = self.demangle_index();
                if ordinal < 0 {
                    return Ok(None);
                }
                let index = self.create_index_node(Kind::OpaqueReturnTypeIndex, ordinal)?;
                let opaque = self.create_with_child(Kind::OpaqueReturnType, Some(index))?;
                self.create_type(opaque)
            }
            b'x' => {
                let type_node = self.demangle_associated_type_simple(None)?;
                self.add_substitution(type_node);
                Ok(type_node)
            }
            b'X' => {
                let type_node = self.demangle_associated_type_compound(None)?;
                self.add_substitution(type_node);
                Ok(type_node)
            }
            b'y' => {
                let base = self.demangle_generic_param_index()?;
                let type_node = self.demangle_associated_type_simple(base)?;
                self.add_substitution(type_node);
                Ok(type_node)
            }
            b'Y' => {
                let base = self.demangle_generic_param_index()?;
                let type_node = self.demangle_associated_type_compound(base)?;
                self.add_substitution(type_node);
                Ok(type_node)
            }
            b'z' => {
                let base = self.get_dependent_generic_param_type(0, 0)?;
                let type_node = self.demangle_associated_type_simple(base)?;
                self.add_substitution(type_node);
                Ok(type_node)
            }
            b'Z' => {
                let base = self.get_dependent_generic_param_type(0, 0)?;
                let type_node = self.demangle_associated_type_compound(base)?;
                self.add_substitution(type_node);
                Ok(type_node)
            }
            // Packs and associated type references: not read here.
            _ => Err(NotReadable),
        }
    }

    fn demangle_associated_type_simple(&mut self, base: Option<Id>) -> R {
        let associated_type_name = self.pop_assoc_type_name()?;
        let base_type = match base {
            Some(base) => self.create_type(Some(base))?,
            None => self.pop_node_kind(Kind::Type),
        };
        let member = self.create_with_children(
            Kind::DependentMemberType,
            &[base_type, associated_type_name],
        )?;
        self.create_type(member)
    }

    fn demangle_associated_type_compound(&mut self, base: Option<Id>) -> R {
        let mut names: Vec<Id> = Vec::new();
        loop {
            let first_element = self.pop_node_kind(Kind::FirstElementMarker).is_some();
            let Some(name) = self.pop_assoc_type_name()? else {
                return Ok(None);
            };
            names.push(name);
            if first_element {
                break;
            }
        }
        let mut base_type = match base {
            Some(base) => self.create_type(Some(base))?,
            None => self.pop_node_kind(Kind::Type),
        };
        while let Some(name) = names.pop() {
            let dependent = self.create_node(Kind::DependentMemberType)?;
            let dependent = self.add_child(Some(dependent), base_type);
            let with_name = self.add_child(dependent, Some(name));
            base_type = self.create_type(with_name)?;
        }
        Ok(base_type)
    }

    fn pop_assoc_type_name(&mut self) -> R {
        let protocol = self.pop_node_kind(Kind::Type);
        if protocol.is_some() && !self.is_protocol_node(protocol) {
            return Ok(None);
        }
        let identifier = self.pop_node_kind(Kind::Identifier);
        let associated_type =
            self.create_with_child(Kind::DependentAssociatedTypeRef, identifier)?;
        self.add_child(associated_type, protocol);
        Ok(associated_type)
    }

    fn get_dependent_generic_param_type(&mut self, depth: i64, index: i64) -> R {
        if depth < 0 || index < 0 {
            return Ok(None);
        }
        let param = self.create_node(Kind::DependentGenericParamType)?;
        let depth_node = self.create_index_node(Kind::Index, depth)?;
        self.push_child(param, depth_node);
        let index_node = self.create_index_node(Kind::Index, index)?;
        self.push_child(param, index_node);
        Ok(Some(param))
    }

    fn demangle_generic_param_index(&mut self) -> R {
        if self.next_if("d") {
            let depth = self.demangle_index() + 1;
            let index = self.demangle_index();
            return self.get_dependent_generic_param_type(depth, index);
        }
        if self.next_if("z") {
            return self.get_dependent_generic_param_type(0, 0);
        }
        if self.peek_char() == b's' {
            // A constrained existential's Self: not read here.
            return Err(NotReadable);
        }
        let index = self.demangle_index() + 1;
        self.get_dependent_generic_param_type(0, index)
    }

    fn pop_protocol_conformance(&mut self) -> R {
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

    fn demangle_thunk_or_specialization(&mut self) -> R {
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

    fn demangle_key_path_thunk_helper(&mut self, c: u8) -> R {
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

    fn demangle_generic_specialization(&mut self, kind: Kind, dropped: Option<Id>) -> R {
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

    fn demangle_generic_specialization_with_dropped_arguments(&mut self, c: u8) -> R {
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

    fn demangle_function_specialization(&mut self) -> R {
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

    fn create_param_kind(&mut self, param: Id, value: i64) -> Res<Id> {
        let kind = self.create_index_node(Kind::FunctionSignatureSpecializationParamKind, value)?;
        self.push_child(param, kind);
        Ok(param)
    }

    fn demangle_func_spec_param(&mut self, kind: Kind) -> R {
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

    fn add_func_spec_param_number(&mut self, param: Id, kind: i64) -> Res<bool> {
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

    fn demangle_spec_attributes(&mut self, kind: Kind) -> R {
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

    fn demangle_witness(&mut self) -> R {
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

    fn demangle_outlined_value_operation(&mut self) -> R {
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

    fn demangle_special_type(&mut self) -> R {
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
    fn wrap_popped_type(&mut self, kind: Kind) -> R {
        let type_node = self.pop_node_kind(Kind::Type);
        let wrapped = self.create_with_child(kind, type_node)?;
        self.create_type(wrapped)
    }

    fn demangle_metatype_representation(&mut self) -> R {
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

    fn demangle_type_annotation(&mut self) -> R {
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

    fn demangle_accessor(&mut self, child: Option<Id>) -> R {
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

    fn demangle_function_entity(&mut self) -> R {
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

    fn demangle_entity(&mut self, kind: Kind) -> R {
        let type_node = self.pop_node_kind(Kind::Type);
        let label_list = self.pop_function_param_labels(type_node)?;
        let name = self.pop_node_if(is_decl_name_kind);
        let context = self.pop_context()?;
        match label_list {
            Some(_) => self.create_with_children(kind, &[context, name, label_list, type_node]),
            None => self.create_with_children(kind, &[context, name, type_node]),
        }
    }

    fn demangle_subscript(&mut self) -> R {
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

    fn demangle_protocol_list(&mut self) -> R {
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

    fn demangle_generic_signature(&mut self, has_param_counts: bool) -> R {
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

    fn demangle_generic_requirement(&mut self) -> R {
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

    fn demangle_layout_requirement(&mut self, constrained_type: Option<Id>) -> R {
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

    fn demangle_generic_type(&mut self) -> R {
        let generic_signature = self.pop_node_kind(Kind::DependentGenericSignature);
        let type_node = self.pop_node_kind(Kind::Type);
        let dependent =
            self.create_with_children(Kind::DependentGenericType, &[generic_signature, type_node])?;
        self.create_type(dependent)
    }

    fn demangle_value_witness(&mut self) -> R {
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
    fn is_declaration(&self, node: Option<Id>) -> bool {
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
    fn is_code_symbol(&self, node: Id) -> bool {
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

    fn is_protocol_node(&self, node: Option<Id>) -> bool {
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

/// `Demangle::genericParameterName`: A, B, ..., Z, AB, ...; A1 one level in.
fn generic_parameter_name(depth: i64, index: i64) -> String {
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
enum TypePrinting {
    NoType,
    WithColon,
    FunctionStyle,
}

/// Kinds whose printed form needs no parentheses before "?" or ".Type".
fn is_simple_type_kind(kind: Kind) -> bool {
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
fn is_function_style_kind(kind: Kind) -> bool {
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
fn is_function_type_kind(kind: Kind) -> bool {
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

fn accessor_name(kind: Kind) -> Option<&'static str> {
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

fn outlined_prefix(kind: Kind) -> Option<&'static str> {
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

fn prefix_then_child(kind: Kind) -> Option<&'static str> {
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

fn key_path_prefix(kind: Kind) -> Option<&'static str> {
    Some(match kind {
        Kind::KeyPathGetterThunkHelper => "key path getter for ",
        Kind::KeyPathSetterThunkHelper => "key path setter for ",
        Kind::KeyPathUnappliedMethodThunkHelper => "key path unapplied method ",
        Kind::KeyPathAppliedMethodThunkHelper => "key path applied method ",
        _ => return None,
    })
}

fn is_specialization_kind(kind: Kind) -> bool {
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
struct SimplifiedPrinter<'a> {
    nodes: &'a [Node],
    out: String,
    specialization_prefix_printed: bool,
    steps: usize,
}

type P = Res<Option<Id>>;

impl<'a> SimplifiedPrinter<'a> {
    fn new(nodes: &'a [Node]) -> Self {
        Self {
            nodes,
            out: String::new(),
            specialization_prefix_printed: false,
            steps: 0,
        }
    }

    fn print_root(mut self, root: Id) -> Res<String> {
        self.print(root, 0, false)?;
        Ok(self.out)
    }

    fn node(&self, id: Id) -> Res<&'a Node> {
        self.nodes.get(id).ok_or(NotReadable)
    }

    fn kind(&self, id: Id) -> Res<Kind> {
        Ok(self.node(id)?.kind)
    }

    fn children_len(&self, id: Id) -> Res<usize> {
        Ok(self.node(id)?.children.len())
    }

    fn write(&mut self, text: &str) -> Res<()> {
        self.out.push_str(text);
        if self.out.len() > MAX_OUTPUT_LENGTH {
            return Err(NotReadable);
        }
        Ok(())
    }

    fn child(&self, node: Id, index: usize) -> Res<Id> {
        // The real printer prints "<null node pointer>" or worse.
        self.node(node)?
            .children
            .get(index)
            .copied()
            .ok_or(NotReadable)
    }

    fn child_if(&self, node: Id, kind: Kind) -> Res<Option<Id>> {
        for found in &self.node(node)?.children {
            if self.kind(*found)? == kind {
                return Ok(Some(*found));
            }
        }
        Ok(None)
    }

    fn print_children(&mut self, node: Id, depth: usize, separator: Option<&str>) -> Res<()> {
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

    fn text_of(&self, node: Id) -> Res<&'a str> {
        self.node(node)?.text.as_deref().ok_or(NotReadable)
    }

    fn index_of(&self, node: Id) -> Res<i64> {
        self.node(node)?.index.ok_or(NotReadable)
    }

    fn print(&mut self, node: Id, depth: usize, as_prefix_context: bool) -> P {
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
            // Markers, requirements, specialization details and reference storage: never
            // printed with these options, or not worth a guess.
            _ => Err(NotReadable),
        }
    }

    fn print_abstract_storage(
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
    fn print_entity(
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

    fn print_entity_type(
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

    fn print_function_type(&mut self, label_list: Option<Id>, node: Id, depth: usize) -> Res<()> {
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

    fn print_function_parameters(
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

    fn print_with_parens(&mut self, type_node: Id, depth: usize) -> Res<()> {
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

    fn print_bound_generic(&mut self, node: Id, depth: usize) -> Res<()> {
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

    fn print_bound_generic_no_sugar(&mut self, node: Id, depth: usize) -> Res<()> {
        let nominal = self.child(node, 0)?;
        self.print(nominal, depth + 1, false)?;
        self.write("<")?;
        let args = self.child(node, 1)?;
        self.print_children(args, depth, Some(", "))?;
        self.write(">")
    }

    /// Where clauses are not shown: the parameters, as `<A, B><A1>`.
    fn print_generic_signature(&mut self, node: Id) -> Res<()> {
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

    fn need_space_before_type(&self, type_node: Id) -> Res<bool> {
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

    fn is_simple_type(&self, node: Id) -> Res<bool> {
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

    fn is_existential_type(&self, node: Id) -> Res<bool> {
        Ok(matches!(
            self.kind(node)?,
            Kind::ExistentialMetatype
                | Kind::ProtocolList
                | Kind::ProtocolListWithClass
                | Kind::ProtocolListWithAnyObject
        ))
    }

    fn is_swift_module(&self, node: Option<Id>) -> bool {
        node.and_then(|id| self.nodes.get(id)).is_some_and(|node| {
            node.kind == Kind::Module && node.text.as_deref() == Some(STDLIB_NAME)
        })
    }

    fn is_identifier(&self, node: Option<Id>, text: &str) -> bool {
        node.and_then(|id| self.nodes.get(id))
            .is_some_and(|node| node.kind == Kind::Identifier && node.text.as_deref() == Some(text))
    }

    /// `NodePrinter::findSugar`: Swift's Optional, Array and Dictionary.
    fn find_sugar(&self, node: Id) -> Res<Sugar> {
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
enum Sugar {
    None,
    Optional,
    ImplicitlyUnwrappedOptional,
    Array,
    Dictionary,
}

fn mangling_prefix_length(symbol: &str) -> usize {
    MANGLING_PREFIXES
        .iter()
        .find(|prefix| symbol.starts_with(**prefix))
        .map_or(0, |prefix| prefix.len())
}

/// What a symbol table's name may hold; swift-demangle reads the same: `^[A-Za-z0-9_$.]+$`.
fn is_mangled_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c == b'.')
}

/// JavaScript's `String.prototype.trim`: white space and line terminators off both ends.
pub(crate) fn js_trim(text: &str) -> &str {
    text.trim_matches(crate::apple_symbols::is_js_space)
}

/// The simplified form `swift-demangle --simplified` prints (Node's `demangleSwiftSymbol`), or
/// `None` for anything this does not read.
pub fn demangle_swift_symbol(symbol: &str) -> Option<String> {
    let name = js_trim(symbol);
    // JavaScript counts UTF-16 units; a name past the limit in bytes is past it there too, or
    // holds a character no mangling holds.
    if name.len() > MAX_SYMBOL_LENGTH || !is_mangled_name(name) {
        return None;
    }
    let prefix_length = mangling_prefix_length(name);
    if prefix_length == 0 || prefix_length == name.len() {
        return None;
    }
    let mut demangler = Demangler::new(name);
    let root = demangler.demangle_symbol(prefix_length).ok()?;
    let nodes = demangler.nodes.as_slice();
    let printed = match tree_depth(nodes, root) {
        Some(depth) if depth <= PRINTED_IN_PLACE_DEPTH => {
            SimplifiedPrinter::new(nodes).print_root(root).ok()?
        }
        _ => print_with_room(nodes, root)?,
    };

    // A context that prints as nothing - a closure directly in a module reads "closure #1 in "
    // - leaves the name dangling: not a name.
    if printed.is_empty() || js_trim(&printed) != printed {
        return None;
    }
    Some(printed)
}

/// Where the depth of a tree stands, for each node, as [`tree_depth`] reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reached {
    Not,
    /// Its children are being read: it is on the way down to the node read now.
    Below,
    Done(usize),
}

/// How many levels the tree under `root` has, its root's counted, read without recursion: the
/// longest way down it, a node shared by several (a substitution) read once. `None` when a node
/// is its own descendant, which the printer would go round until [`MAX_PRINT_DEPTH`].
fn tree_depth(nodes: &[Node], root: Id) -> Option<usize> {
    let mut reached = vec![Reached::Not; nodes.len()];
    // Each node to read, and whether its children have been read.
    let mut pending: Vec<(Id, bool)> = vec![(root, false)];
    while let Some((id, children_read)) = pending.pop() {
        let Some(node) = nodes.get(id) else {
            continue;
        };
        if children_read {
            let deepest = node
                .children
                .iter()
                .filter_map(|child| match reached.get(*child) {
                    Some(Reached::Done(depth)) => Some(*depth),
                    _ => None,
                })
                .max()
                .unwrap_or(0);
            if let Some(slot) = reached.get_mut(id) {
                *slot = Reached::Done(deepest + 1);
            }
            continue;
        }
        if reached.get(id) != Some(&Reached::Not) {
            continue;
        }
        if let Some(slot) = reached.get_mut(id) {
            *slot = Reached::Below;
        }
        pending.push((id, true));
        for child in &node.children {
            match reached.get(*child) {
                Some(Reached::Below) => return None,
                Some(Reached::Not) => pending.push((*child, false)),
                _ => {}
            }
        }
    }
    match reached.get(root) {
        Some(Reached::Done(depth)) => Some(*depth),
        _ => Some(0),
    }
}

/// The tree printed on a thread of its own, whose stack holds every level the printer reads: a
/// tree deeper than [`PRINTED_IN_PLACE_DEPTH`], or one a node of which is its own descendant. As
/// the printer reads it, and `None` when no thread can be started for it.
fn print_with_room(nodes: &[Node], root: Id) -> Option<String> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("swift-demangle".to_string())
            .stack_size(DEEP_PRINT_STACK_SIZE)
            .spawn_scoped(scope, || {
                SimplifiedPrinter::new(nodes).print_root(root).ok()
            })
            .ok()?
            .join()
            .ok()
            .flatten()
    })
}

/// How a symbol reads to a person (Node's `toAppleSymbolDisplayName`): a Swift name demangled,
/// anything else (Objective-C `-[CartViewController checkout]`, C `main`, C++ `_ZN...`, a
/// Swift name this cannot read) as given, trimmed. Never empty for a non-empty name.
pub fn to_apple_symbol_display_name(symbol: &str) -> String {
    let name = js_trim(symbol);
    if name.is_empty() {
        return symbol.to_string();
    }
    demangle_swift_symbol(name).unwrap_or_else(|| name.to_string())
}
