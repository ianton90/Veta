//! Editing subcommands: each reads the file, adds a step and writes it, in
//! place or to `--output`.

use std::io::Write;
use std::ops::Range;
use std::path::PathBuf;

use veta_core::Rows;
use veta_core::arrow::array::BooleanBufferBuilder;

use super::*;
use crate::Error;

/// Which rows: `--top N`, `--bottom N` or `--rows` ranges.
#[derive(Debug, Clone, PartialEq, Eq, clap::Args)]
#[command(group(clap::ArgGroup::new("which").required(true).args(["top", "bottom", "rows"])))]
pub struct RowsArgs {
    file: PathBuf,
    /// The first N rows.
    #[arg(long, value_name = "N")]
    top: Option<usize>,
    /// The last N rows.
    #[arg(long, value_name = "N")]
    bottom: Option<usize>,
    /// Row numbers and ranges, from 1, e.g. 5 or 10-20.
    #[arg(long)]
    rows: Vec<String>,
}

impl RowsArgs {
    /// The rows meant, 0-based, in a table of `num_rows` rows.
    fn ranges(&self, num_rows: usize) -> Result<Vec<Range<usize>>, Error> {
        let ranges = match (self.top, self.bottom) {
            (Some(n), _) => std::iter::once(0..count(n, num_rows)?).collect(),
            (_, Some(n)) => std::iter::once(num_rows - count(n, num_rows)?..num_rows).collect(),
            _ => parse_rows(&self.rows)?,
        };
        match ranges.iter().find(|r| r.end > num_rows) {
            Some(bad) => Err(Error::Usage(format!(
                "row {} is past the end ({num_rows} rows)",
                bad.end
            ))),
            None => Ok(ranges),
        }
    }

    /// The rows meant, as the core takes them.
    fn rows(&self, num_rows: usize) -> Result<Rows, Error> {
        let ranges = self.ranges(num_rows)?;
        if let [one] = ranges.as_slice() {
            return Ok(Rows::Range(one.clone()));
        }
        let mut mask = BooleanBufferBuilder::new(num_rows);
        mask.append_n(num_rows, false);
        for range in ranges {
            for row in range {
                mask.set_bit(row, true);
            }
        }
        Ok(Rows::Mask(mask.finish()))
    }
}

/// `n` rows of `num_rows`: at least one, at most all.
fn count(n: usize, num_rows: usize) -> Result<usize, Error> {
    match n {
        0 => Err(Error::Usage("the number of rows must be above 0".into())),
        n if n > num_rows => Err(Error::Usage(format!("there are only {num_rows} rows"))),
        n => Ok(n),
    }
}

/// Runs an editing subcommand.
pub(crate) fn run(command: crate::Command, out: &mut impl Write) -> Result<(), Error> {
    use crate::Command as C;
    match command {
        C::SetCell {
            file,
            row,
            column,
            value,
            null,
            output,
        } => {
            let row = row_index(row)?;
            let value = if null { None } else { value };
            edit(&file, &output, out, |df| {
                let schema = df.schema();
                let field = schema
                    .field_with_name(&column)
                    .map_err(|_| Error::Usage(format!("no column named {column:?}")))?;
                let value = veta_core::values::parse_value(value.as_deref(), field.data_type())?;
                Ok(df.set(row, column.as_str(), value)?)
            })
        }
        C::InsertRows {
            file,
            top,
            bottom,
            at,
            count,
            output,
        } => edit(&file, &output, out, |df| {
            let rows = df.num_rows()?;
            let at = match (top, bottom, at) {
                (true, _, _) => 0,
                (_, true, _) => rows,
                (_, _, Some(at)) if row_index(at)? <= rows => row_index(at)?,
                (_, _, Some(at)) => {
                    return Err(Error::Usage(format!(
                        "row {at} is past the end ({rows} rows)"
                    )));
                }
                _ => return Err(Error::Usage("use --top, --bottom or --at".into())),
            };
            Ok(df.insert_rows(at, count)?)
        }),
        C::DeleteRows { rows, output } => edit(&rows.file.clone(), &output, out, |df| {
            let rows = rows.rows(df.num_rows()?)?;
            Ok(df.drop_rows(rows)?)
        }),
        C::KeepRows { rows, output } => edit(&rows.file.clone(), &output, out, |df| {
            let rows = rows.rows(df.num_rows()?)?;
            Ok(df.keep_rows(rows)?)
        }),
        C::AddColumn {
            file,
            name,
            data_type,
            at,
            output,
        } => {
            let data_type = parse_type(&data_type)?;
            let at = at.map(row_index).transpose()?;
            edit(&file, &output, out, |df| {
                let at = at.unwrap_or(df.num_columns());
                Ok(df.insert_column(&name, data_type, at)?)
            })
        }
        C::RemoveColumn {
            file,
            names,
            output,
        } => edit(&file, &output, out, |df| Ok(df.drop_columns(names)?)),
        C::RenameColumn {
            file,
            from,
            to,
            output,
        } => edit(&file, &output, out, |df| Ok(df.rename([(from, to)])?)),
        C::MoveColumn {
            file,
            name,
            to,
            output,
        } => {
            let to = row_index(to)?;
            edit(&file, &output, out, |df| Ok(df.move_column(&name, to)?))
        }
        _ => Err(Error::Usage("not an editing command".into())),
    }
}
