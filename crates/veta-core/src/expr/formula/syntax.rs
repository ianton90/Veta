//! Formula text to a syntax tree: tokens, then precedence climbing. Each
//! node keeps where it starts in the text, for errors.

use crate::error::{Result, invalid};

/// Deepest nesting of brackets, signs, `NOT` and chained operators: parsing
/// and evaluation call themselves once per level, so a formula nested
/// thousands deep (in a recipe, say) would overflow the stack.
pub(super) const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(String),
    Text(String),
    Column(String),
    Name(String),
    Op(&'static str),
    Open,
    Close,
    Comma,
}

/// A token and the character it starts at.
type At<T> = (T, usize);

/// A parsed formula, before its names are looked up: what a front end
/// reads back from formulas it wrote (the filter dialog's conditions).
#[derive(Debug, Clone, PartialEq)]
pub enum Ast {
    /// A column, by name.
    Column(String),
    Int(i64),
    Float(f64),
    Text(String),
    Bool(bool),
    Null,
    /// `-x`
    Neg(Box<Node>),
    /// `NOT x` or `not(x)`
    Not(Box<Node>),
    /// An operator between two values, as the tree writes it: `+ - * / %
    /// ^ & = <> < <= > >= AND OR` (`!=` is `<>`, `&&` is `AND`, …).
    Binary(&'static str, Box<Node>, Box<Node>),
    /// A function: its name as written, and its arguments.
    Call(String, Vec<Node>),
}

/// A node of a parsed formula and the character it starts at (from 0).
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub ast: Ast,
    pub at: usize,
}

fn lex(source: &str) -> Result<Vec<At<Token>>> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        let fail = |e| super::at(e, start);
        let token = match c {
            '(' => Token::Open,
            ')' => Token::Close,
            ',' => Token::Comma,
            '[' => {
                // `]]` inside stands for `]` (see `column_ref`).
                let mut name = String::new();
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return Err(fail(invalid!(FormulaMissingBracket))),
                        Some(']') if chars.get(i + 1) == Some(&']') => {
                            name.push(']');
                            i += 2;
                        }
                        Some(']') => break,
                        Some(&c) => {
                            name.push(c);
                            i += 1;
                        }
                    }
                }
                Token::Column(name)
            }
            '"' => {
                let mut text = String::new();
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return Err(fail(invalid!(FormulaMissingQuote))),
                        Some('"') if chars.get(i + 1) == Some(&'"') => {
                            text.push('"');
                            i += 1;
                        }
                        Some('"') => break,
                        Some(&c) => text.push(c),
                    }
                    i += 1;
                }
                Token::Text(text)
            }
            c if c.is_ascii_digit()
                || (c == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit)) =>
            {
                while let Some(&next) = chars.get(i + 1) {
                    let exponent = matches!(next, 'e' | 'E')
                        && chars
                            .get(i + 2)
                            .is_some_and(|c| c.is_ascii_digit() || *c == '-' || *c == '+');
                    if next.is_ascii_digit() || next == '.' {
                        i += 1;
                    } else if exponent {
                        i += 2;
                    } else {
                        break;
                    }
                }
                Token::Number(chars[start..=i].iter().collect())
            }
            c if c.is_alphabetic() || c == '_' => {
                // Names may have a module in front: `norm.mean`.
                while chars
                    .get(i + 1)
                    .is_some_and(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
                {
                    i += 1;
                }
                Token::Name(chars[start..=i].iter().collect())
            }
            _ => {
                let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
                let op = ["<=", ">=", "<>", "!=", "==", "&&", "||"]
                    .into_iter()
                    .find(|op| *op == two)
                    .or_else(|| {
                        ["+", "-", "*", "/", "%", "^", "&", "=", "<", ">", "!"]
                            .into_iter()
                            .find(|op| op.starts_with(c))
                    })
                    .ok_or_else(|| fail(invalid!(FormulaUnexpected, text = c)))?;
                i += op.len() - 1;
                Token::Op(match op {
                    "!=" => "<>",
                    "==" => "=",
                    "&&" => "AND",
                    "||" => "OR",
                    "!" => "NOT",
                    op => op,
                })
            }
        };
        tokens.push((token, start));
        i += 1;
    }
    Ok(tokens)
}

struct Parser {
    tokens: Vec<At<Token>>,
    pos: usize,
    /// Levels open right now.
    depth: usize,
    /// Where the text ends, for errors past the last token.
    end: usize,
}

impl Parser {
    fn here(&self) -> usize {
        self.tokens.get(self.pos).map_or(self.end, |(_, at)| *at)
    }

    /// Opens a level, refusing past [`MAX_DEPTH`].
    fn enter(&mut self, more: usize) -> Result<()> {
        if self.depth + more > MAX_DEPTH {
            let at = self.here();
            return Err(super::at(invalid!(FormulaTooDeep, max = MAX_DEPTH), at));
        }
        self.depth += 1;
        Ok(())
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos).map(|(t, _)| t)
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.peek().cloned();
        self.pos += 1;
        token
    }

    fn word(&self, word: &str) -> bool {
        match self.peek() {
            Some(Token::Name(w)) => w.eq_ignore_ascii_case(word),
            Some(Token::Op(op)) => *op == word,
            _ => false,
        }
    }

    /// The binary operator next, as written in the tree, and how tightly it
    /// binds.
    fn binary_op(&self) -> Option<(&'static str, u8)> {
        let op = match self.peek()? {
            Token::Name(w) if w.eq_ignore_ascii_case("or") => "OR",
            Token::Name(w) if w.eq_ignore_ascii_case("and") => "AND",
            // `NOT` is the only operator not between two values.
            Token::Op(op) if *op != "NOT" => op,
            _ => return None,
        };
        let precedence = match op {
            "OR" => 1,
            "AND" => 2,
            "=" | "<>" | "<" | "<=" | ">" | ">=" => 4,
            "&" => 5,
            "+" | "-" => 6,
            "*" | "/" | "%" => 7,
            _ => 8,
        };
        Some((op, precedence))
    }

    fn expression(&mut self, min: u8) -> Result<Node> {
        self.enter(0)?;
        let mut left = self.unary()?;
        // Each operator in a chain (`a + b + c`) nests the left side once more.
        let mut chain = 0;
        while let Some((op, precedence)) = self.binary_op() {
            if precedence < min {
                break;
            }
            self.next();
            // `^` groups to the right: `2 ^ 3 ^ 2` is `2 ^ (3 ^ 2)`.
            let next = if op == "^" {
                precedence
            } else {
                precedence + 1
            };
            let right = self.expression(next)?;
            chain += 1;
            self.enter(chain)?;
            self.depth -= 1;
            let at = left.at;
            left = Node {
                ast: Ast::Binary(op, Box::new(left), Box::new(right)),
                at,
            };
        }
        self.depth -= 1;
        Ok(left)
    }

    fn unary(&mut self) -> Result<Node> {
        let at = self.here();
        if self.word("not") || self.word("NOT") {
            self.next();
            // Binds looser than comparisons: `NOT a = b` is `NOT (a = b)`.
            let inner = self.expression(3)?;
            return Ok(Node {
                ast: Ast::Not(Box::new(inner)),
                at,
            });
        }
        if self.peek() == Some(&Token::Op("-")) {
            self.next();
            self.enter(0)?;
            let inner = self.unary()?;
            self.depth -= 1;
            return Ok(Node {
                ast: Ast::Neg(Box::new(inner)),
                at,
            });
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Node> {
        let at = self.here();
        let fail = |e| super::at(e, at);
        let ast = match self.next() {
            Some(Token::Number(n)) => match n.parse::<i64>() {
                Ok(i) => Ast::Int(i),
                Err(_) if n.chars().all(|c| c.is_ascii_digit()) => {
                    return Err(fail(invalid!(FormulaTooLarge, text = n)));
                }
                Err(_) => Ast::Float(
                    n.parse()
                        .map_err(|_| fail(invalid!(FormulaNotNumber, text = n)))?,
                ),
            },
            Some(Token::Text(t)) => Ast::Text(t),
            Some(Token::Column(c)) => Ast::Column(c),
            Some(Token::Open) => {
                let inner = self.expression(0)?;
                if self.next() != Some(Token::Close) {
                    return Err(fail(invalid!(FormulaMissingParen)));
                }
                return Ok(inner);
            }
            Some(Token::Name(name)) if self.peek() == Some(&Token::Open) => {
                self.next();
                let mut args = Vec::new();
                if self.peek() == Some(&Token::Close) {
                    self.next();
                } else {
                    loop {
                        args.push(self.expression(0)?);
                        match self.next() {
                            Some(Token::Comma) => {}
                            Some(Token::Close) => break,
                            _ => {
                                let missing = invalid!(FormulaMissingParenAfter, function = name);
                                return Err(fail(missing));
                            }
                        }
                    }
                }
                Ast::Call(name, args)
            }
            Some(Token::Name(name)) => match name.to_ascii_lowercase().as_str() {
                "true" => Ast::Bool(true),
                "false" => Ast::Bool(false),
                "null" => Ast::Null,
                _ => Ast::Column(name),
            },
            Some(Token::Op(op)) => return Err(fail(invalid!(FormulaUnexpected, text = op))),
            Some(Token::Close) => return Err(fail(invalid!(FormulaUnexpected, text = ")"))),
            Some(Token::Comma) => return Err(fail(invalid!(FormulaUnexpected, text = ","))),
            None => return Err(fail(invalid!(FormulaIncomplete))),
        };
        Ok(Node { ast, at })
    }
}

/// The syntax tree of `source`.
pub fn parse(source: &str) -> Result<Node> {
    let tokens = lex(source)?;
    if tokens.is_empty() {
        return Err(invalid!(FormulaEmpty));
    }
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
        end: source.chars().count(),
    };
    let node = parser.expression(0)?;
    if let Some((token, at)) = parser.tokens.get(parser.pos) {
        let text = match token {
            Token::Number(t) | Token::Name(t) => t.clone(),
            Token::Text(t) => format!("\"{t}\""),
            Token::Column(c) => super::column_ref(c),
            Token::Op(op) => (*op).to_owned(),
            Token::Open => "(".into(),
            Token::Close => ")".into(),
            Token::Comma => ",".into(),
        };
        return Err(super::at(invalid!(FormulaTrailing, text = text), *at));
    }
    Ok(node)
}
