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

mod demangler;
mod demangler_spec;
mod printer;

use demangler::*;
use printer::*;

/// The longest symbol read; a longer one is shown as it is.
pub(super) const MAX_SYMBOL_LENGTH: usize = 4096;

/// Bounds on the work one symbol may cause.
pub(super) const MAX_NODES: usize = 50000;
pub(super) const MAX_STACK: usize = 4096;
pub(super) const MAX_IDENTIFIER_LENGTH: usize = 4096;
pub(super) const MAX_OUTPUT_LENGTH: usize = 4096;
pub(super) const MAX_PRINT_STEPS: usize = 50000;

/// `NodePrinter::MaxDepth`: deeper trees print "<<too complex>>" there.
pub(super) const MAX_PRINT_DEPTH: usize = 768;

/// How deep a tree may be to be printed where it was demangled. The printer recurses once a
/// level, up to [`MAX_PRINT_DEPTH`], and a build without optimizations takes some 2.7 KB of
/// stack a level: more than a thread's 2 MiB (tokio's workers', the test harness's) holds at
/// 768. Every symbol an app holds is far shallower; a deeper tree is printed on a thread of its
/// own ([`print_with_room`]).
pub(super) const PRINTED_IN_PLACE_DEPTH: usize = 64;

/// The stack of the thread a deep tree is printed on: room for every level the printer reads,
/// many times over. Reserved, not used: a thread's stack takes memory only as it grows.
pub(super) const DEEP_PRINT_STACK_SIZE: usize = 64 * 1024 * 1024;

/// `SubstitutionMerging::MaxRepeatCount`.
pub(super) const MAX_REPEAT_COUNT: i64 = 2048;

/// `Demangler::MaxNumWords`.
pub(super) const MAX_NUM_WORDS: usize = 26;

/// `MAX_SPECIALIZATION_PASS`.
pub(super) const MAX_SPECIALIZATION_PASS: i64 = 10;

pub(super) const INT_MAX: i64 = 2_147_483_647;

/// What a read that finds nothing returns (Node's `-1000`).
pub(super) const NOTHING: i64 = -1000;

pub(super) const STDLIB_NAME: &str = "Swift";
pub(super) const MANGLING_MODULE_OBJC: &str = "__C";
pub(super) const MANGLING_MODULE_CLANG_IMPORTER: &str = "__C_Synthesized";

/// The prefixes read: Swift 5 and later (`$s`), and Swift 4.2 / 5.0 (`$S`).
pub(super) const MANGLING_PREFIXES: [&str; 4] = ["_$s", "$s", "_$S", "$S"];

/// The end of the text, where Node's demangler reads `""`. No mangling holds it.
pub(super) const END: u8 = 0;

/// What a node is: Swift's own node kinds, named as its `DemangleNodes.def` names them, one of
/// which (`FunctionSignatureSpecializationParamKind`) ends in this enum's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub(super) enum Kind {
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
pub(super) struct Node {
    pub(super) kind: Kind,
    pub(super) text: Option<String>,
    pub(super) index: Option<i64>,
    pub(super) children: Vec<Id>,
}

/// A node, by its place in the arena.
pub(super) type Id = usize;

/// Where the input uses something this port does not read, or where the real demangler or
/// printer would not give one clean name (Node's `NotReadable`). The symbol then reads as
/// `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct NotReadable;

pub(super) type Res<T> = Result<T, NotReadable>;

pub(super) fn is_digit(c: u8) -> bool {
    c.is_ascii_digit()
}

pub(super) fn is_lower_letter(c: u8) -> bool {
    c.is_ascii_lowercase()
}

pub(super) fn is_upper_letter(c: u8) -> bool {
    c.is_ascii_uppercase()
}

pub(super) fn is_letter(c: u8) -> bool {
    is_lower_letter(c) || is_upper_letter(c)
}

/// `ManglingUtils.h`: where a substitution word starts.
pub(super) fn is_word_start(c: u8) -> bool {
    c != END && !is_digit(c) && c != b'_'
}

/// `ManglingUtils.h`: where a substitution word ends.
pub(super) fn is_word_end(c: u8, previous: u8) -> bool {
    if c == b'_' || c == END {
        return true;
    }
    !is_upper_letter(previous) && is_upper_letter(c)
}

pub(super) fn is_context_kind(kind: Kind) -> bool {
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

pub(super) fn is_decl_name_kind(kind: Kind) -> bool {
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

pub(super) fn is_any_generic_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Structure | Kind::Class | Kind::Enum | Kind::Protocol | Kind::TypeAlias
    )
}

pub(super) fn is_requirement_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::DependentGenericSameTypeRequirement
            | Kind::DependentGenericLayoutRequirement
            | Kind::DependentGenericConformanceRequirement
            | Kind::DependentGenericInverseConformanceRequirement
    )
}

pub(super) fn is_function_attr_kind(kind: Kind) -> bool {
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
pub(super) fn is_non_consuming_generic_args_kind(kind: Kind) -> bool {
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
pub(super) fn is_declaration_kind(kind: Kind) -> bool {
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
pub(super) fn is_generated_code_kind(kind: Kind) -> bool {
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

pub(super) fn is_entity(kind: Kind) -> bool {
    kind == Kind::Type || is_context_kind(kind)
}

/// `StandardTypesMangling.def`: `S` + letter.
pub(super) fn standard_type(c: u8) -> Option<(Kind, &'static str)> {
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
pub(super) fn concurrency_type(c: u8) -> Option<(Kind, &'static str)> {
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
pub(super) fn builtin_type_name(c: u8) -> Option<&'static str> {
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
pub(super) fn value_witness(code: &[u8]) -> Option<&'static str> {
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
pub(super) const SPEC_CONSTANT_PROP_FUNCTION: i64 = 0;
pub(super) const SPEC_CONSTANT_PROP_GLOBAL: i64 = 1;
pub(super) const SPEC_CONSTANT_PROP_INTEGER: i64 = 2;
pub(super) const SPEC_CONSTANT_PROP_FLOAT: i64 = 3;
pub(super) const SPEC_CONSTANT_PROP_STRING: i64 = 4;
pub(super) const SPEC_CLOSURE_PROP: i64 = 5;
pub(super) const SPEC_BOX_TO_VALUE: i64 = 6;
pub(super) const SPEC_BOX_TO_STACK: i64 = 7;
pub(super) const SPEC_INOUT_TO_OUT: i64 = 8;
pub(super) const SPEC_CONSTANT_PROP_KEY_PATH: i64 = 9;
pub(super) const SPEC_CONSTANT_PROP_STRUCT: i64 = 10;
pub(super) const SPEC_CLOSURE_PROP_PREVIOUS_ARG: i64 = 11;
pub(super) const SPEC_DEAD: i64 = 1 << 6;
pub(super) const SPEC_OWNED_TO_GUARANTEED: i64 = 1 << 7;
pub(super) const SPEC_SROA: i64 = 1 << 8;
pub(super) const SPEC_GUARANTEED_TO_OWNED: i64 = 1 << 9;
pub(super) const SPEC_EXISTENTIAL_TO_GENERIC: i64 = 1 << 10;

pub(super) fn mangling_prefix_length(symbol: &str) -> usize {
    MANGLING_PREFIXES
        .iter()
        .find(|prefix| symbol.starts_with(**prefix))
        .map_or(0, |prefix| prefix.len())
}

/// What a symbol table's name may hold; swift-demangle reads the same: `^[A-Za-z0-9_$.]+$`.
pub(super) fn is_mangled_name(name: &str) -> bool {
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
pub(super) enum Reached {
    Not,
    /// Its children are being read: it is on the way down to the node read now.
    Below,
    Done(usize),
}

/// How many levels the tree under `root` has, its root's counted, read without recursion: the
/// longest way down it, a node shared by several (a substitution) read once. `None` when a node
/// is its own descendant, which the printer would go round until [`MAX_PRINT_DEPTH`].
pub(super) fn tree_depth(nodes: &[Node], root: Id) -> Option<usize> {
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
pub(super) fn print_with_room(nodes: &[Node], root: Id) -> Option<String> {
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
