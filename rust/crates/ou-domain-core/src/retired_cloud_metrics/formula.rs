//! Whether a metric formula reads as OneUptime's evaluator reads one (Node's
//! `MetricFormulaEvaluator.validateFormula`): its tokenizer, its shunting-yard parse into
//! reverse Polish notation (`toRpn`, `assertValidRpn`) and the variables it names
//! (`collectVariableNames`). The evaluator itself is `ou_monitor::metric_formula`, which this
//! crate cannot depend on; a move of a formula asks only this - whether it parses, and which
//! variables it names - and asks it exactly as the evaluator answers it.

use ou_model_hooks::js;

/// An operator of a formula, unary or binary (`Operator`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operator {
    UnaryMinus,
    UnaryPlus,
    Power,
    Multiply,
    Divide,
    Remainder,
    Add,
    Subtract,
}

impl Operator {
    /// The binary operator a character is, as the tokenizer reads it.
    const fn of(c: char) -> Option<Self> {
        match c {
            '+' => Some(Self::Add),
            '-' => Some(Self::Subtract),
            '*' => Some(Self::Multiply),
            '/' => Some(Self::Divide),
            '%' => Some(Self::Remainder),
            '^' => Some(Self::Power),
            _ => None,
        }
    }

    /// `OPERATOR_PRECEDENCE`.
    const fn precedence(self) -> u8 {
        match self {
            Self::UnaryMinus | Self::UnaryPlus => 4,
            Self::Power => 3,
            Self::Multiply | Self::Divide | Self::Remainder => 2,
            Self::Add | Self::Subtract => 1,
        }
    }

    /// `RIGHT_ASSOCIATIVE`.
    const fn is_right_associative(self) -> bool {
        matches!(self, Self::Power | Self::UnaryMinus | Self::UnaryPlus)
    }

    /// As the evaluator names it in its messages.
    const fn text(self) -> &'static str {
        match self {
            Self::UnaryMinus => "u-",
            Self::UnaryPlus => "u+",
            Self::Power => "^",
            Self::Multiply => "*",
            Self::Divide => "/",
            Self::Remainder => "%",
            Self::Add => "+",
            Self::Subtract => "-",
        }
    }
}

/// One token of a formula (`Token`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Number,
    Variable(String),
    Operator(Operator),
    LeftParen,
    RightParen,
}

/// `isNumberChar`: whether `c` carries on the number literal read so far.
fn is_number_char(c: char, buffer: &str) -> bool {
    if c.is_ascii_digit() {
        return true;
    }
    if c == '.' && !buffer.contains('.') {
        return true;
    }
    if matches!(c, 'e' | 'E') && !buffer.contains(['e', 'E']) && !buffer.is_empty() {
        return true;
    }
    matches!(c, '+' | '-') && buffer.ends_with(['e', 'E'])
}

/// `isIdentifierStart`.
pub(crate) const fn is_identifier_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

/// `isIdentifierPart`.
pub(crate) const fn is_identifier_part(c: char) -> bool {
    is_identifier_start(c) || c.is_ascii_digit()
}

/// `tokenize`: a formula's tokens, or why it has none. Positions are counted in UTF-16 units,
/// as JavaScript counts them.
fn tokenize(expression: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = expression.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    while let Some(&c) = chars.get(index) {
        if matches!(c, ' ' | '\t' | '\n') {
            index += 1;
            continue;
        }
        // A number, with an optional decimal and exponent; a decimal may start without its 0.
        let starts_number = c.is_ascii_digit()
            || (c == '.' && chars.get(index + 1).is_some_and(char::is_ascii_digit));
        if starts_number {
            let mut buffer = String::new();
            while let Some(&next) = chars.get(index) {
                if !is_number_char(next, &buffer) {
                    break;
                }
                buffer.push(next);
                index += 1;
            }
            tokens.push(Token::Number);
            continue;
        }
        // A variable: "$a", or a bare "a".
        if c == '$' || is_identifier_start(c) {
            if c == '$' {
                index += 1;
            }
            let mut identifier = String::new();
            while let Some(&next) = chars.get(index) {
                if !is_identifier_part(next) {
                    break;
                }
                identifier.push(next);
                index += 1;
            }
            if identifier.is_empty() {
                return Err("Unexpected character \"$\" without a variable name.".to_string());
            }
            tokens.push(Token::Variable(identifier));
            continue;
        }
        let token = match c {
            '(' => Token::LeftParen,
            ')' => Token::RightParen,
            _ => match Operator::of(c) {
                Some(operator) => Token::Operator(operator),
                None => {
                    let position: usize = chars[..index].iter().map(|c| c.len_utf16()).sum();
                    return Err(format!(
                        "Unexpected character \"{c}\" at position {position}."
                    ));
                }
            },
        };
        tokens.push(token);
        index += 1;
    }
    Ok(tokens)
}

/// `parseToRpn`: a formula's tokens in evaluation order, its unary signs told apart from its
/// binary ones, or why it does not parse.
fn to_rpn(expression: &str) -> Result<Vec<Token>, String> {
    let tokens = tokenize(expression)?;
    let mut output = Vec::with_capacity(tokens.len());
    let mut stack: Vec<Token> = Vec::new();
    // The token before, as tokenized: a sign after an operator or a "(" is unary.
    let mut previous: Option<&Token> = None;
    for token in &tokens {
        match token {
            Token::Number | Token::Variable(_) => output.push(token.clone()),
            Token::Operator(raw) => {
                let is_unary = matches!(raw, Operator::Add | Operator::Subtract)
                    && matches!(previous, None | Some(Token::Operator(_) | Token::LeftParen));
                let operator = match (raw, is_unary) {
                    (Operator::Subtract, true) => Operator::UnaryMinus,
                    (Operator::Add, true) => Operator::UnaryPlus,
                    (operator, _) => *operator,
                };
                while let Some(Token::Operator(top)) = stack.last() {
                    let top = *top;
                    if top.precedence() > operator.precedence()
                        || (top.precedence() == operator.precedence()
                            && !operator.is_right_associative())
                    {
                        stack.pop();
                        output.push(Token::Operator(top));
                    } else {
                        break;
                    }
                }
                stack.push(Token::Operator(operator));
            }
            Token::LeftParen => stack.push(Token::LeftParen),
            Token::RightParen => {
                let mut found_left_paren = false;
                while let Some(top) = stack.pop() {
                    if top == Token::LeftParen {
                        found_left_paren = true;
                        break;
                    }
                    output.push(top);
                }
                if !found_left_paren {
                    return Err("Mismatched parentheses in formula.".to_string());
                }
            }
        }
        previous = Some(token);
    }
    while let Some(top) = stack.pop() {
        if matches!(top, Token::LeftParen | Token::RightParen) {
            return Err("Mismatched parentheses in formula.".to_string());
        }
        output.push(top);
    }
    assert_valid_rpn(&output)?;
    Ok(output)
}

/// `assertValidRpn`: every operator has its operands, and the formula reduces to one value.
fn assert_valid_rpn(rpn: &[Token]) -> Result<(), String> {
    let mut depth: usize = 0;
    for token in rpn {
        match token {
            Token::Number | Token::Variable(_) => depth += 1,
            Token::Operator(operator @ (Operator::UnaryMinus | Operator::UnaryPlus)) => {
                if depth < 1 {
                    let sign = &operator.text()[1..];
                    return Err(format!(
                        "Invalid formula: unary \"{sign}\" is missing its operand."
                    ));
                }
            }
            Token::Operator(operator) => {
                if depth < 2 {
                    return Err(format!(
                        "Invalid formula: operator \"{}\" is missing an operand.",
                        operator.text()
                    ));
                }
                depth -= 1;
            }
            Token::LeftParen | Token::RightParen => {}
        }
    }
    match depth {
        0 => Err("Invalid formula: expression is empty.".to_string()),
        1 => Ok(()),
        _ => Err("Invalid formula: expression does not reduce to a single value. Did you forget an operator between two values?".to_string()),
    }
}

/// `collectVariableNames`: the variables a parsed formula names, in lower case, each once.
fn collect_variable_names(rpn: &[Token]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for token in rpn {
        if let Token::Variable(name) = token {
            let name = name.to_lowercase();
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// `validateFormula`: a formula's syntax checked without evaluating it, and every variable it
/// names one of `available_variables` (whatever their case): why not, when it is not.
pub fn validate_formula(formula: &str, available_variables: &[String]) -> Result<(), String> {
    let trimmed = js::trim(formula);
    if trimmed.is_empty() {
        return Err("Formula is required.".to_string());
    }
    let rpn = to_rpn(trimmed)?;
    let available: Vec<String> = available_variables
        .iter()
        .map(|variable| variable.to_lowercase())
        .collect();
    match collect_variable_names(&rpn)
        .into_iter()
        .find(|variable| !available.contains(variable))
    {
        Some(variable) => Err(format!(
            "Formula references unknown variable \"${variable}\"."
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid(formula: &str, available: &[&str]) -> Result<(), String> {
        let available: Vec<String> = available.iter().map(ToString::to_string).collect();
        validate_formula(formula, &available)
    }

    #[test]
    fn a_formula_of_known_variables_reads_whatever_their_case_and_their_dollar() {
        assert_eq!(valid("$a / $b * 100", &["a", "b"]), Ok(()));
        assert_eq!(valid("(a / 60) + (B / 60)", &["A", "b"]), Ok(()));
        assert_eq!(valid("-a ^ 2", &["a"]), Ok(()));
        assert_eq!(valid("+$a", &["a"]), Ok(()));
        assert_eq!(valid("2 ^ -a", &["a"]), Ok(()));
        assert_eq!(valid("$a * 1e3 + .5 - 1.5E-2", &["a"]), Ok(()));
        assert_eq!(valid("a % 7\t*\n2", &["a"]), Ok(()));
        assert_eq!(valid("  $a  ", &["a"]), Ok(()));
        // "$1" names a variable called 1, as the evaluator reads it.
        assert_eq!(valid("$1 * 2", &["1"]), Ok(()));
    }

    #[test]
    fn what_the_evaluator_refuses_is_refused_with_its_words() {
        assert_eq!(valid("", &[]), Err("Formula is required.".to_string()));
        assert_eq!(valid("   ", &[]), Err("Formula is required.".to_string()));
        assert_eq!(
            valid("($a * 2", &["a"]),
            Err("Mismatched parentheses in formula.".to_string())
        );
        assert_eq!(
            valid("$a * 2)", &["a"]),
            Err("Mismatched parentheses in formula.".to_string())
        );
        assert_eq!(
            valid("$a +", &["a"]),
            Err("Invalid formula: operator \"+\" is missing an operand.".to_string())
        );
        assert_eq!(
            valid("a**b", &["a", "b"]),
            Err("Invalid formula: operator \"*\" is missing an operand.".to_string())
        );
        assert_eq!(
            valid("-", &[]),
            Err("Invalid formula: unary \"-\" is missing its operand.".to_string())
        );
        assert_eq!(
            valid("()", &[]),
            Err("Invalid formula: expression is empty.".to_string())
        );
        assert_eq!(
            valid("a b", &["a", "b"]),
            Err("Invalid formula: expression does not reduce to a single value. Did you forget an operator between two values?".to_string())
        );
        assert_eq!(
            valid("$ + 1", &[]),
            Err("Unexpected character \"$\" without a variable name.".to_string())
        );
        assert_eq!(
            valid("a & b", &["a", "b"]),
            Err("Unexpected character \"&\" at position 2.".to_string())
        );
        // Only a space, a tab and a newline are white space to the tokenizer.
        assert_eq!(
            valid("a\r+ b", &["a", "b"]),
            Err("Unexpected character \"\r\" at position 1.".to_string())
        );
        // Positions are UTF-16 units, as JavaScript counts them.
        assert_eq!(
            valid("é + ¿", &[]),
            Err("Unexpected character \"é\" at position 0.".to_string())
        );
        assert_eq!(
            valid("$a * $c", &["a"]),
            Err("Formula references unknown variable \"$c\".".to_string())
        );
        // "1ee" is the number "1e" and the variable "e".
        assert_eq!(
            valid("1ee", &[]),
            Err("Invalid formula: expression does not reduce to a single value. Did you forget an operator between two values?".to_string())
        );
        assert_eq!(
            valid("1ee", &["e"]),
            Err("Invalid formula: expression does not reduce to a single value. Did you forget an operator between two values?".to_string())
        );
        assert_eq!(
            valid("a.b", &["a", "b"]),
            Err("Unexpected character \".\" at position 1.".to_string())
        );
    }
}
