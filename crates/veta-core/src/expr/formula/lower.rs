//! A syntax tree to an [`Expr`], over the columns of the step's input:
//! operators, and functions by name (see [`super::functions`]).

use arrow::datatypes::{DataType, Schema};

use super::functions::find;
use super::syntax::{Ast, Node};
use crate::error::{Result, invalid};
use crate::expr::stats::Dist;
use crate::expr::{Expr, col, lit, math, text};
use crate::frame::Null;

/// What a formula's part stands for: a value, or a distribution (the
/// argument of `pdf`, `cdf`, `inv_cdf` and `rand`).
pub(super) enum Lowered {
    Expr(Expr),
    Dist(Dist),
}

/// `node` as an expression over `schema`.
pub(super) fn lower(node: &Node, schema: &Schema) -> Result<Expr> {
    match lowered(node, schema)? {
        Lowered::Expr(e) => Ok(e),
        Lowered::Dist(_) => Err(super::at(
            invalid!(FormulaUsage, usage = "pdf(x, normal(0, 1))"),
            node.at,
        )),
    }
}

fn lowered(node: &Node, schema: &Schema) -> Result<Lowered> {
    let expr = |n: &Node| lower(n, schema);
    let e = match &node.ast {
        Ast::Column(name) => {
            if schema.index_of(name).is_err() {
                return Err(super::at(invalid!(ColumnNotFound, column = name), node.at));
            }
            col(name.as_str())
        }
        Ast::Int(i) => lit(*i),
        Ast::Float(f) => lit(*f),
        Ast::Text(t) => lit(t.as_str()),
        Ast::Bool(b) => lit(*b),
        Ast::Null => lit(Null),
        // A negative number is a value, as Rust writes it.
        Ast::Neg(inner) => match &inner.ast {
            Ast::Int(i) => lit(-*i),
            Ast::Float(f) => lit(-*f),
            _ => -expr(inner)?,
        },
        Ast::Not(inner) => !expr(inner)?,
        Ast::Binary(op, a, b) => {
            let (a, b) = (expr(a)?, expr(b)?);
            match *op {
                "+" => a + b,
                "-" => a - b,
                "*" => a * b,
                "/" => a / b,
                "%" => a % b,
                "^" => math::pow(a, b),
                "&" => text::concat([a, b], ""),
                "=" => a.equals(b),
                "<>" => !a.equals(b),
                "<" => a.less(b),
                "<=" => a.less_eq(b),
                ">" => a.greater(b),
                ">=" => a.greater_eq(b),
                "AND" => a & b,
                _ => a | b,
            }
        }
        Ast::Call(name, args) => {
            let function = find(name)
                .ok_or_else(|| super::at(invalid!(UnknownFunction, function = name), node.at))?;
            let mut lowered = Vec::with_capacity(args.len());
            for arg in args {
                lowered.push(Arg {
                    value: lowered_arg(arg, schema)?,
                    node: arg.clone(),
                });
            }
            let mut call = Args {
                usage: function.usage,
                args: lowered,
                schema,
            };
            return (function.build)(&mut call).map_err(|e| super::at(e, node.at));
        }
    };
    Ok(Lowered::Expr(e))
}

fn lowered_arg(node: &Node, schema: &Schema) -> Result<Lowered> {
    lowered(node, schema)
}

/// One argument of a function.
pub(super) struct Arg {
    pub(super) value: Lowered,
    pub(super) node: Node,
}

/// The arguments of a function, with what it needs to read them.
pub(super) struct Args<'a> {
    pub(super) usage: &'static str,
    pub(super) args: Vec<Arg>,
    schema: &'a Schema,
}

impl Args<'_> {
    /// How to call the function, as the error.
    pub(super) fn usage(&self) -> crate::error::Error {
        invalid!(FormulaUsage, usage = self.usage)
    }

    pub(super) fn len(&self) -> usize {
        self.args.len()
    }

    /// Checks there are from `min` to `max` arguments.
    pub(super) fn count(&self, min: usize, max: usize) -> Result<()> {
        match (min..=max).contains(&self.len()) {
            true => Ok(()),
            false => Err(self.usage()),
        }
    }

    /// Argument `i` as an expression.
    pub(super) fn expr(&self, i: usize) -> Result<Expr> {
        match self.args.get(i).map(|a| &a.value) {
            Some(Lowered::Expr(e)) => Ok(e.clone()),
            _ => Err(self.usage()),
        }
    }

    /// Arguments `from..` as expressions.
    pub(super) fn exprs(&self, from: usize) -> Result<Vec<Expr>> {
        (from..self.len()).map(|i| self.expr(i)).collect()
    }

    /// The type of argument `i`.
    pub(super) fn data_type(&self, i: usize) -> Result<DataType> {
        self.expr(i)?.data_type(self.schema)
    }

    /// Whether argument `i` is a list.
    pub(super) fn is_list(&self, i: usize) -> bool {
        self.data_type(i).is_ok_and(|t| {
            matches!(
                t,
                DataType::List(_) | DataType::LargeList(_) | DataType::FixedSizeList(..)
            )
        })
    }

    /// Whether argument `i` is a date or time.
    pub(super) fn is_date(&self, i: usize) -> bool {
        self.data_type(i).is_ok_and(|t| {
            matches!(
                t,
                DataType::Date32 | DataType::Date64 | DataType::Timestamp(..)
            )
        })
    }

    /// Whether argument `i` is written as `TRUE` or `FALSE`.
    pub(super) fn is_bool(&self, i: usize) -> bool {
        self.args
            .get(i)
            .is_some_and(|a| matches!(a.node.ast, Ast::Bool(_)))
    }

    /// Whether argument `i` is written as text.
    pub(super) fn is_text(&self, i: usize) -> bool {
        self.args
            .get(i)
            .is_some_and(|a| matches!(a.node.ast, Ast::Text(_)))
    }

    /// Argument `i`, written as a number.
    pub(super) fn number(&self, i: usize) -> Result<f64> {
        let node = &self.args.get(i).ok_or_else(|| self.usage())?.node;
        let (sign, ast) = match &node.ast {
            Ast::Neg(inner) => (-1.0, &inner.ast),
            ast => (1.0, ast),
        };
        match ast {
            Ast::Int(n) => Ok(sign * *n as f64),
            Ast::Float(f) => Ok(sign * f),
            _ => Err(self.usage()),
        }
    }

    /// Argument `i`, written as a whole number.
    pub(super) fn whole(&self, i: usize) -> Result<i64> {
        let n = self.number(i)?;
        match n.fract() == 0.0 && n.abs() < 9.0e15 {
            true => Ok(n as i64),
            false => Err(self.usage()),
        }
    }

    /// Argument `i`, written as a whole number from 0.
    pub(super) fn count_of(&self, i: usize) -> Result<u64> {
        u64::try_from(self.whole(i)?).map_err(|_| self.usage())
    }

    /// Argument `i`, written as `TRUE` or `FALSE`.
    pub(super) fn bool(&self, i: usize) -> Result<bool> {
        match self.args.get(i).map(|a| &a.node.ast) {
            Some(Ast::Bool(b)) => Ok(*b),
            _ => Err(self.usage()),
        }
    }

    /// Argument `i`, written as text.
    pub(super) fn text(&self, i: usize) -> Result<String> {
        match self.args.get(i).map(|a| &a.node.ast) {
            Some(Ast::Text(t)) => Ok(t.clone()),
            _ => Err(self.usage()),
        }
    }

    /// Argument `i`, written as one of `options` (any case).
    pub(super) fn option<T: Copy>(&self, i: usize, options: &[(&str, T)]) -> Result<T> {
        let text = self.text(i)?;
        options
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(&text))
            .map(|(_, v)| *v)
            .ok_or_else(|| self.usage())
    }

    /// Argument `i` as a distribution.
    pub(super) fn dist(&self, i: usize) -> Result<Dist> {
        match self.args.get(i).map(|a| &a.value) {
            Some(Lowered::Dist(d)) => Ok(*d),
            _ => Err(self.usage()),
        }
    }
}
