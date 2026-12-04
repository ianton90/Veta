//! Struct functions (decision 87): a field of a struct (`.field(name)`,
//! which chains), a struct of values, and a struct with a field set.
//!
//! ```no_run
//! # use veta_core::expr::{col, structs};
//! let lat = col("address").field("geo").field("lat");
//! let point = structs::of([("x", col("x")), ("y", col("y"))]);
//! let moved = structs::with_field(col("point"), "x", col("point").field("x") + 1);
//! ```

use std::sync::Arc;

use arrow::array::{Array, ArrayRef, AsArray, StructArray, make_array};
use arrow::buffer::NullBuffer;
use arrow::datatypes::{DataType, Field, Fields};

use super::{Eval, Expr, Function};
use crate::display::type_name;
use crate::error::{Result, invalid};

/// The fields of struct type `t`, or an error naming `function`.
fn needs_struct(function: &str, t: &DataType) -> Result<Fields> {
    match t {
        DataType::Struct(fields) => Ok(fields.clone()),
        _ => Err(invalid!(
            FormulaNeedsStruct,
            what = function,
            data_type = type_name(t)
        )),
    }
}

/// `array` with the nulls of `parent` added (a field of a null struct is
/// null).
fn with_nulls(array: &ArrayRef, parent: Option<&NullBuffer>) -> Result<ArrayRef> {
    let nulls = NullBuffer::union(parent, array.nulls());
    let data = array.to_data().into_builder().nulls(nulls).build()?;
    Ok(make_array(data))
}

#[derive(Debug)]
struct GetField(String);

impl Function for GetField {
    fn formula(&self, args: &[String]) -> Option<String> {
        let name = super::formula::quoted(&self.0);
        Some(super::formula::call("field", &[args[0].clone(), name]))
    }

    fn name(&self) -> &str {
        "field"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        let fields = needs_struct("field", &args[0])?;
        let (_, field) = fields
            .find(&self.0)
            .ok_or_else(|| invalid!(FieldNotFound, at = type_name(&args[0]), field = self.0))?;
        Ok(field.data_type().clone())
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let x = args[0].as_struct();
        let child = x
            .column_by_name(&self.0)
            .ok_or_else(|| invalid!(FieldNotFound, at = "struct", field = self.0))?;
        with_nulls(child, x.nulls())
    }
}

impl Expr {
    /// The field `name` of a struct (null where the struct is).
    pub fn field(self, name: &str) -> Expr {
        Expr::call(GetField(name.to_owned()), vec![self])
    }
}

/// A struct of the named values.
pub fn of<N: Into<String>, E: Into<Expr>>(fields: impl IntoIterator<Item = (N, E)>) -> Expr {
    let (names, values): (Vec<String>, Vec<Expr>) = fields
        .into_iter()
        .map(|(n, e)| (n.into(), e.into()))
        .unzip();
    Expr::call(Of(names), values)
}

#[derive(Debug)]
struct Of(Vec<String>);

impl Function for Of {
    fn formula(&self, args: &[String]) -> Option<String> {
        let all: Vec<String> = self
            .0
            .iter()
            .zip(args)
            .flat_map(|(name, value)| [super::formula::quoted(name), value.clone()])
            .collect();
        Some(super::formula::call("struct", &all))
    }

    fn name(&self) -> &str {
        "of"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        if self.0.is_empty() {
            return Err(invalid!(StructNoFields));
        }
        let mut fields: Vec<Field> = Vec::with_capacity(args.len());
        for (name, t) in self.0.iter().zip(args) {
            if name.trim().is_empty() {
                return Err(invalid!(FieldNameEmpty));
            }
            if fields.iter().any(|f| f.name() == name) {
                return Err(invalid!(FieldExists, at = "struct", field = name));
            }
            fields.push(Field::new(name, t.clone(), true));
        }
        Ok(DataType::Struct(fields.into()))
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let types: Vec<DataType> = args.iter().map(|a| a.data_type().clone()).collect();
        let fields = needs_struct("of", &self.data_type(&types)?)?;
        Ok(Arc::new(StructArray::try_new(fields, args.to_vec(), None)?))
    }
}

/// `x` with field `name` set to `value`: in its place, or added at the end.
pub fn with_field(x: impl Into<Expr>, name: &str, value: impl Into<Expr>) -> Expr {
    Expr::call(WithField(name.to_owned()), vec![x.into(), value.into()])
}

#[derive(Debug)]
struct WithField(String);

impl Function for WithField {
    fn formula(&self, args: &[String]) -> Option<String> {
        let name = super::formula::quoted(&self.0);
        Some(super::formula::call(
            "with_field",
            &[args[0].clone(), name, args[1].clone()],
        ))
    }

    fn name(&self) -> &str {
        "with_field"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        if self.0.trim().is_empty() {
            return Err(invalid!(FieldNameEmpty));
        }
        let mut fields: Vec<Field> = needs_struct("with_field", &args[0])?
            .iter()
            .map(|f| f.as_ref().clone())
            .collect();
        let field = Field::new(&self.0, args[1].clone(), true);
        match fields.iter().position(|f| f.name() == &self.0) {
            Some(i) => fields[i] = field,
            None => fields.push(field),
        }
        Ok(DataType::Struct(fields.into()))
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let types: Vec<DataType> = args.iter().map(|a| a.data_type().clone()).collect();
        let t = self.data_type(&types)?;
        let fields = needs_struct("with_field", &t)?;
        let x = args[0].as_struct();
        let mut columns = x.columns().to_vec();
        match x.fields().iter().position(|f| f.name() == &self.0) {
            Some(i) => columns[i] = args[1].clone(),
            None => columns.push(args[1].clone()),
        }
        Ok(Arc::new(StructArray::try_new(
            fields,
            columns,
            x.nulls().cloned(),
        )?))
    }
}
