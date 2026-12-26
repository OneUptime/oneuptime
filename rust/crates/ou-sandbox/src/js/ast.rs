//! Abstract Syntax Tree definitions for the bounded ECMAScript engine in `ou-sandbox`.

use crate::js::source::SourceText;
use std::sync::Arc;

/// Declaration keyword kind (`const`, `let`, `var`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarKind {
    /// Block-scoped constant (`const`).
    Const,
    /// Block-scoped variable (`let`).
    Let,
    /// Function-scoped hoisted variable (`var`).
    Var,
}

/// Element inside an array destructuring pattern (`[a, b = 1, ...rest]`).
#[derive(Debug, Clone)]
pub enum ArrayPatternItem {
    /// Elided hole (`[, b]`).
    Hole,
    /// Positional binding with optional default expression.
    Item {
        /// Target binding pattern.
        pattern: BindingPattern,
        /// Optional default expression used when value is `undefined`.
        default: Option<Expr>,
    },
    /// Rest element (`...rest`).
    Rest(BindingPattern),
}

/// Property entry inside an object destructuring pattern (`{ a, b: alias = 1, [k]: v, ...rest }`).
#[derive(Debug, Clone)]
pub enum ObjectPatternItem {
    /// Named property binding `key: pattern = default`.
    Prop {
        /// Property key name.
        key: String,
        /// Target binding pattern.
        pattern: BindingPattern,
        /// Optional default expression used when value is `undefined`.
        default: Option<Expr>,
    },
    /// Computed property binding `[keyExpr]: pattern = default`.
    ComputedProp {
        /// Key expression evaluated at destructuring time.
        key_expr: Expr,
        /// Target binding pattern.
        pattern: BindingPattern,
        /// Optional default expression used when value is `undefined`.
        default: Option<Expr>,
    },
    /// Rest properties (`...rest`).
    Rest(String),
}

/// Variable declaration or destructuring binding target.
#[derive(Debug, Clone)]
pub enum BindingPattern {
    /// Single identifier: `const x = ...`.
    Ident(String),
    /// Member or index assignment target inside destructuring assignment (`[a[i], obj.x] = ...`).
    Target(Box<Expr>),
    /// Object destructuring: `const { a, b: alias = 1, ...rest } = ...`.
    Object(Vec<ObjectPatternItem>),
    /// Array destructuring: `const [a, b = 2, ...rest] = ...`.
    Array(Vec<ArrayPatternItem>),
}

/// Function or method parameter (`a`, `a = 1`, `{ a } = {}`, `...rest`).
#[derive(Debug, Clone)]
pub struct Param {
    /// Parameter binding target.
    pub pattern: BindingPattern,
    /// Optional default initializer.
    pub default: Option<Expr>,
    /// `true` for rest parameters (`...args`).
    pub rest: bool,
}

/// The code of a function. Whoever runs it holds all of it, and with it the text it was read
/// from: what the two take is given back when nobody does any more.
#[derive(Debug, Default)]
pub struct FunctionCode {
    /// Parameter list.
    pub params: Vec<Param>,
    /// Function body statements.
    pub body: Vec<Stmt>,
    /// The function as it is written, for `Function.prototype.toString`. Empty for a function of
    /// the engine's own.
    pub text: SourceText,
}

/// Parsed function or arrow definition.
#[derive(Debug, Clone)]
pub struct FnDef {
    /// Optional function name.
    pub name: Option<String>,
    /// Its parameters and its body.
    pub code: Arc<FunctionCode>,
    /// `true` for arrow functions (lexical `this`, no `arguments`).
    pub is_arrow: bool,
    /// `true` for `async function` / `async (...) => ...`.
    pub is_async: bool,
    /// `true` for generator functions (`function*`).
    pub is_generator: bool,
}

/// Kind of method declared on a class body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberKind {
    /// Regular method `foo() {}`.
    Method,
    /// Getter `get foo() {}`.
    Getter,
    /// Setter `set foo(v) {}`.
    Setter,
}

/// Method, getter, or setter declared on a class.
#[derive(Debug, Clone)]
pub struct ClassMember {
    /// Property name (unused when `computed_key` is `Some`).
    pub name: String,
    /// Optional computed property key (`[expr]() {}`).
    pub computed_key: Option<Expr>,
    /// `true` for `static` members.
    pub is_static: bool,
    /// Method, getter, or setter.
    pub kind: MemberKind,
    /// Function definition.
    pub func: FnDef,
}

/// Instance or static class field (`x = 1;`, `static y = 2;`, `#priv = 3;`).
#[derive(Debug, Clone)]
pub struct ClassField {
    /// Field name (unused when `computed_key` is `Some`).
    pub name: String,
    /// Optional computed property key (`[expr] = val;`).
    pub computed_key: Option<Expr>,
    /// `true` for `static` fields.
    pub is_static: bool,
    /// Optional initializer expression.
    pub init: Option<Expr>,
}

/// Parsed ES6 `class` declaration or expression.
#[derive(Debug, Clone)]
pub struct ClassDef {
    /// Class name (always `Some` for declarations, optional for expressions).
    pub name: Option<String>,
    /// Optional `extends SuperClass` expression.
    pub super_class: Option<Box<Expr>>,
    /// Optional `constructor(...) { ... }`.
    pub constructor: Option<FnDef>,
    /// Instance and static methods/getters/setters.
    pub members: Vec<ClassMember>,
    /// Instance and static fields.
    pub fields: Vec<Arc<ClassField>>,
    /// Static initialization blocks (`static { ... }`).
    pub static_blocks: Vec<Vec<Stmt>>,
    /// The class as it is written, for `Class.toString()`.
    pub text: SourceText,
}

/// Top-level or block statement.
#[derive(Debug, Clone)]
pub enum Stmt {
    /// Variable declaration (`const`, `let`, `var`).
    VarDecl {
        /// Declaration kind (`const`, `let`, `var`).
        kind: VarKind,
        /// Binding target.
        pattern: BindingPattern,
        /// Optional initializer expression.
        init: Option<Expr>,
    },
    /// Declarations made by one `const`, `let` or `var`, in order, in the
    /// scope the statement is in.
    Declarations(Vec<Stmt>),
    /// Named function declaration.
    FnDecl {
        /// Function name.
        name: String,
        /// Function definition.
        def: FnDef,
    },
    /// Named class declaration.
    ClassDecl(ClassDef),
    /// Lexical block `{ ... }`.
    Block(Vec<Stmt>),
    /// Expression statement.
    Expr(Expr),
    /// `if (cond) then_branch else else_branch`.
    If {
        /// Condition expression.
        cond: Expr,
        /// Branch executed when `cond` is truthy.
        then_branch: Box<Stmt>,
        /// Optional `else` branch.
        else_branch: Option<Box<Stmt>>,
    },
    /// `while (cond) body`.
    While {
        /// Loop condition.
        cond: Expr,
        /// Loop body.
        body: Box<Stmt>,
    },
    /// `do body while (cond);`.
    DoWhile {
        /// Loop body.
        body: Box<Stmt>,
        /// Loop condition.
        cond: Expr,
    },
    /// C-style `for (init; cond; update) body`.
    For {
        /// Optional initializer statement.
        init: Option<Box<Stmt>>,
        /// Optional loop condition.
        cond: Option<Expr>,
        /// Optional post-iteration update expression.
        update: Option<Expr>,
        /// Loop body.
        body: Box<Stmt>,
    },
    /// `for (const/let/var x of iterable) body`, `for await (const x of iterable) body`,
    /// `for ([a, b] of iterable) body`, or `for (... in obj) body`.
    ForIter {
        /// `Some(kind)` if declared with `const`/`let`/`var`; `None` for bare assignment head.
        binding_kind: Option<VarKind>,
        /// What each item is bound or assigned to.
        binding: BindingPattern,
        /// `true` for `for..of`, `false` for `for..in`.
        is_of: bool,
        /// `true` for `for await (... of ...)`.
        is_await: bool,
        /// Target expression.
        target: Expr,
        /// Loop body.
        body: Box<Stmt>,
    },
    /// Labeled statement (`label: stmt`).
    Labeled {
        /// Label name.
        label: String,
        /// Target statement.
        body: Box<Stmt>,
    },
    /// `switch (discriminant) { case ...: ... default: ... }`.
    Switch {
        /// Expression matched against cases.
        discriminant: Expr,
        /// Ordered case arms (`test = None` for `default`).
        cases: Vec<SwitchCase>,
    },
    /// `try { ... } catch (err) { ... } finally { ... }`.
    Try {
        /// Try block statements.
        try_block: Vec<Stmt>,
        /// Optional catch binding pattern and handler body.
        catch_clause: Option<(Option<BindingPattern>, Vec<Stmt>)>,
        /// Optional finally block.
        finally_block: Option<Vec<Stmt>>,
    },
    /// `return expr;`.
    Return(Option<Expr>),
    /// `throw expr;`.
    Throw(Expr),
    /// `break;` or `break label;`.
    Break(Option<String>),
    /// `continue;` or `continue label;`.
    Continue(Option<String>),
}

/// One arm of a `switch` statement.
#[derive(Debug, Clone)]
pub struct SwitchCase {
    /// `Some(expr)` for `case expr:`, `None` for `default:`.
    pub test: Option<Expr>,
    /// Statements inside this case arm.
    pub body: Vec<Stmt>,
}

/// Object literal entry (`key: val`, `[expr]: val`, `get k() {}`, `set k(v) {}`, or `...spread`).
#[derive(Debug, Clone)]
pub enum ObjEntry {
    /// Named property `key: value`.
    Prop(String, Expr),
    /// Computed property `[keyExpr]: value`.
    ComputedProp(Expr, Expr),
    /// Getter `get key() { ... }`.
    Getter(PropertyKey, FnDef),
    /// Setter `set key(v) { ... }`.
    Setter(PropertyKey, FnDef),
    /// Spread entry `...expr`.
    Spread(Expr),
}

/// Name of a method in an object literal.
#[derive(Debug, Clone)]
pub enum PropertyKey {
    /// `key`
    Named(String),
    /// `[keyExpr]`
    Computed(Expr),
}

/// Array literal element (`expr`, `...spread`, or elided hole).
#[derive(Debug, Clone)]
pub enum ArrayItem {
    /// Single element expression.
    Item(Expr),
    /// Spread expression `...expr`.
    Spread(Expr),
    /// Elided hole (`[1, , 3]`).
    Hole,
}

/// Template literal segment.
#[derive(Debug, Clone)]
pub enum TemplatePart {
    /// Static text segment.
    Text(String),
    /// Interpolated `${expr}` segment.
    Expr(Expr),
}

/// Expression AST node.
#[derive(Debug, Clone)]
pub enum Expr {
    /// `undefined`.
    Undefined,
    /// `null`.
    Null,
    /// Boolean literal.
    Bool(bool),
    /// Numeric literal.
    Number(f64),
    /// BigInt literal (`10n`).
    BigInt(i128),
    /// String literal.
    String(String),
    /// Regular expression literal `/pattern/flags`.
    RegExp {
        /// Pattern source.
        pattern: String,
        /// Flags string.
        flags: String,
    },
    /// Template literal `` `a${x}b` ``.
    Template(Vec<TemplatePart>),
    /// Tagged template literal `` tag`a${x}b` ``.
    TaggedTemplate {
        /// Tag expression invoked with `(strings, ...exprs)`.
        tag: Box<Expr>,
        /// Cooked template strings.
        cooked: Vec<String>,
        /// Raw template strings (`strings.raw`).
        raw: Vec<String>,
        /// Interpolated expressions.
        exprs: Vec<Expr>,
    },
    /// `new.target` meta-property.
    NewTarget,
    /// `a, b`: each in turn, the last's value.
    Sequence(Vec<Expr>),
    /// Identifier reference.
    Ident(String),
    /// `this` keyword.
    This,
    /// `super` keyword.
    Super,
    /// Array literal `[...]`.
    Array(Vec<ArrayItem>),
    /// Object literal `{ ... }`.
    Object(Vec<ObjEntry>),
    /// Function or arrow expression.
    Function(FnDef),
    /// A function expression with a name, which only the function itself knows.
    NamedFunction(FnDef),
    /// Class expression `class Foo extends Bar { ... }`.
    Class(Box<ClassDef>),
    /// Unary operator (`!`, `-`, `+`, `~`, `typeof`, `void`, `delete`).
    Unary {
        /// Operator.
        op: UnaryOp,
        /// Operand expression.
        expr: Box<Expr>,
    },
    /// Prefix/postfix increment or decrement (`++x`, `x++`, `--x`, `x--`).
    Update {
        /// The variable, property or element updated.
        target: Box<Expr>,
        /// `true` for `++`, `false` for `--`.
        increment: bool,
        /// `true` for prefix (`++x`), `false` for postfix (`x++`).
        prefix: bool,
    },
    /// Binary operator (`+`, `-`, `*`, `/`, `%`, `**`, `===`, `&&`, `||`, `??`, `instanceof`, etc.).
    Binary {
        /// Operator.
        op: BinOp,
        /// Left operand.
        left: Box<Expr>,
        /// Right operand.
        right: Box<Expr>,
    },
    /// Conditional ternary `cond ? then_expr : else_expr`.
    Ternary {
        /// Condition.
        cond: Box<Expr>,
        /// True branch.
        then_expr: Box<Expr>,
        /// False branch.
        else_expr: Box<Expr>,
    },
    /// Variable or property assignment (`=`, `+=`, `-=`, `*=`, `/=`, `%=`, `??=`, `||=`, `&&=`).
    Assign {
        /// Left-hand side (`Ident`, `Member`, or `Index`).
        target: Box<Expr>,
        /// Assignment operator.
        op: AssignOp,
        /// Right-hand value expression.
        value: Box<Expr>,
    },
    /// Destructuring assignment (`[a, b] = expr` or `({ a, b } = expr)`).
    DestructureAssign {
        /// Destructuring binding target.
        pattern: BindingPattern,
        /// Right-hand value expression.
        value: Box<Expr>,
    },
    /// Property access `obj.prop` or `obj?.prop`.
    Member {
        /// Target object expression.
        object: Box<Expr>,
        /// Property name.
        property: String,
        /// Optional chaining `?.`.
        optional: bool,
    },
    /// Computed property/index access `obj[index]` or `obj?.[index]`.
    Index {
        /// Target object or array.
        object: Box<Expr>,
        /// Index expression.
        index: Box<Expr>,
        /// Optional chaining `?.[...]`.
        optional: bool,
    },
    /// Function or method invocation `callee(args...)`.
    Call {
        /// Callee expression.
        callee: Box<Expr>,
        /// Argument list (supports spread).
        args: Vec<ArrayItem>,
        /// Optional chaining `?.(...)`.
        optional: bool,
    },
    /// Constructor invocation `new Callee(args...)`.
    New {
        /// Constructor expression.
        callee: Box<Expr>,
        /// Constructor arguments.
        args: Vec<ArrayItem>,
    },
    /// `await expr`.
    Await(Box<Expr>),
    /// `yield expr` or `yield* expr`.
    Yield {
        /// Optional yielded expression.
        value: Option<Box<Expr>>,
        /// `true` for `yield*`.
        delegate: bool,
    },
}

/// Unary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    /// Logical negation `!`.
    Not,
    /// Arithmetic negation `-`.
    Neg,
    /// Unary numeric coercion `+`.
    Plus,
    /// Bitwise NOT `~`.
    BitNot,
    /// `typeof`.
    TypeOf,
    /// `void`.
    Void,
    /// `delete`.
    Delete,
}

/// Binary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `/`
    Div,
    /// `%`
    Mod,
    /// `**`
    Pow,
    /// `===`
    StrictEq,
    /// `!==`
    StrictNe,
    /// `==`
    LooseEq,
    /// `!=`
    LooseNe,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `in`
    In,
    /// `instanceof`
    InstanceOf,
    /// `&&`
    And,
    /// `||`
    Or,
    /// `??`
    Nullish,
    /// `&`
    BitAnd,
    /// `|`
    BitOr,
    /// `^`
    BitXor,
    /// `<<`
    Shl,
    /// `>>`
    Shr,
    /// `>>>`
    Ushr,
}

impl BinOp {
    /// The operator as V8 prints it: `!==` and `!=` print as the `===` and
    /// `==` they negate (see [`BinOp::negates`]).
    pub fn text(self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Mod => "%",
            Self::Pow => "**",
            Self::StrictEq => "===",
            Self::StrictNe => "===",
            Self::LooseEq => "==",
            Self::LooseNe => "==",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::In => "in",
            Self::InstanceOf => "instanceof",
            Self::And => "&&",
            Self::Or => "||",
            Self::Nullish => "??",
            Self::BitAnd => "&",
            Self::BitOr => "|",
            Self::BitXor => "^",
            Self::Shl => "<<",
            Self::Shr => ">>",
            Self::Ushr => ">>>",
        }
    }

    /// Whether V8 reads the operator as the negation of another: `a !== b`
    /// as `!(a === b)`, and `a != b` as `!(a == b)`.
    pub fn negates(self) -> bool {
        matches!(self, Self::StrictNe | Self::LooseNe)
    }
}

impl UnaryOp {
    /// The operator as V8 prints it before its operand.
    pub fn text(self) -> &'static str {
        match self {
            Self::Not => "!",
            Self::Neg => "-",
            Self::Plus => "+",
            Self::BitNot => "~",
            Self::TypeOf => "typeof ",
            Self::Void => "void ",
            Self::Delete => "delete ",
        }
    }
}

/// Assignment operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    /// `=`
    Assign,
    /// `+=`
    AddAssign,
    /// `-=`
    SubAssign,
    /// `*=`
    MulAssign,
    /// `/=`
    DivAssign,
    /// `%=`
    ModAssign,
    /// `**=`
    PowAssign,
    /// `&=`
    BitAndAssign,
    /// `|=`
    BitOrAssign,
    /// `^=`
    BitXorAssign,
    /// `<<=`
    ShlAssign,
    /// `>>=`
    ShrAssign,
    /// `>>>=`
    UshrAssign,
    /// `??=`
    NullishAssign,
    /// `||=`
    OrAssign,
    /// `&&=`
    AndAssign,
}
