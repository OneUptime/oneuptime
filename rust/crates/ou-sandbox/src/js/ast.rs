//! Abstract Syntax Tree definitions for the bounded ECMAScript subset in `ou-sandbox`.

use std::sync::Arc;

/// Variable declaration binding target.
#[derive(Debug, Clone)]
pub enum BindingPattern {
    /// Single identifier: `const x = ...`.
    Ident(String),
    /// Object destructuring: `const { a, b: alias } = ...`.
    Object(Vec<(String, String)>),
    /// Array destructuring: `const [a, b] = ...`.
    Array(Vec<String>),
}

/// Top-level or block statement.
#[derive(Debug, Clone)]
pub enum Stmt {
    /// Variable declaration (`const`, `let`, `var`).
    VarDecl {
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
        /// Parameter names with optional default expressions.
        params: Arc<Vec<(String, Option<Expr>)>>,
        /// Function body statements.
        body: Arc<Vec<Stmt>>,
    },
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
    /// `for (const x of iterable) body` or `for (const k in obj) body`.
    ForIter {
        /// What each item is bound to: a name, or a pattern taking it apart.
        binding: BindingPattern,
        /// `true` for `for..of`, `false` for `for..in`.
        is_of: bool,
        /// Target expression.
        target: Expr,
        /// Loop body.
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
        /// Optional catch binding name and handler body.
        catch_clause: Option<(Option<String>, Vec<Stmt>)>,
        /// Optional finally block.
        finally_block: Option<Vec<Stmt>>,
    },
    /// `return expr;`.
    Return(Option<Expr>),
    /// `throw expr;`.
    Throw(Expr),
    /// `break;`.
    Break,
    /// `continue;`.
    Continue,
}

/// One arm of a `switch` statement.
#[derive(Debug, Clone)]
pub struct SwitchCase {
    /// `Some(expr)` for `case expr:`, `None` for `default:`.
    pub test: Option<Expr>,
    /// Statements inside this case arm.
    pub body: Vec<Stmt>,
}

/// Object literal entry (`key: val` or `...spread`).
#[derive(Debug, Clone)]
pub enum ObjEntry {
    /// Named property `key: value`.
    Prop(String, Expr),
    /// Spread entry `...expr`.
    Spread(Expr),
}

/// Array literal element (`expr` or `...spread`).
#[derive(Debug, Clone)]
pub enum ArrayItem {
    /// Single element expression.
    Item(Expr),
    /// Spread expression `...expr`.
    Spread(Expr),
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
    /// String literal.
    String(String),
    /// Template literal `` `a${x}b` ``.
    Template(Vec<TemplatePart>),
    /// `a, b`: each in turn, the last's value.
    Sequence(Vec<Expr>),
    /// Identifier reference.
    Ident(String),
    /// Array literal `[...]`.
    Array(Vec<ArrayItem>),
    /// Object literal `{ ... }`.
    Object(Vec<ObjEntry>),
    /// Function or arrow expression.
    Function {
        /// Parameters with optional default values.
        params: Arc<Vec<(String, Option<Expr>)>>,
        /// Body statements.
        body: Arc<Vec<Stmt>>,
    },
    /// Unary operator (`!`, `-`, `+`, `typeof`, `void`).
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
    /// Binary operator (`+`, `-`, `*`, `/`, `%`, `**`, `===`, `&&`, `||`, `??`, etc.).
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
    /// `typeof`.
    TypeOf,
    /// `void`.
    Void,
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
}

/// Assignment operators.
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
            Self::And => "&&",
            Self::Or => "||",
            Self::Nullish => "??",
            Self::BitAnd => "&",
            Self::BitOr => "|",
            Self::BitXor => "^",
            Self::Shl => "<<",
            Self::Shr => ">>",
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
            Self::TypeOf => "typeof ",
            Self::Void => "void ",
        }
    }
}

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
    /// `??=`
    NullishAssign,
    /// `||=`
    OrAssign,
    /// `&&=`
    AndAssign,
}
