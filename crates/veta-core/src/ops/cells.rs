//! Cell edits, and the snapshot of the edited columns they are grouped into
//! when they take too much memory.

use std::sync::Arc;

use crate::error::{Result, invalid};
use crate::plan::store::Table;
use crate::plan::{CellView, Context, Effect, Node, Planned, Step};
use crate::recipe::{Cell, Op, value_text};
use crate::source::DataSource;

/// The edits of `cells` as an [`Op::Set`].
fn edits(cells: &CellView) -> Result<Op> {
    let cells = cells
        .edits()
        .into_iter()
        .map(|(column, row, value)| {
            Ok(Cell {
                row,
                column: column.to_string(),
                value: value_text(&value)?,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Op::Set { cells })
}

/// Sets cells to new values.
#[derive(Debug)]
pub(crate) struct SetCells(pub(crate) CellView);

impl Step for SetCells {
    fn op(&self) -> Result<Op> {
        edits(&self.0)
    }

    fn plan(&self, input: &Arc<Node>, _context: &Context) -> Result<Planned> {
        let (columns, last_row) = self.0.reach();
        for column in columns {
            input
                .schema()
                .index_of(&column)
                .map_err(|_| invalid!(ColumnNotFound, column = column))?;
        }
        let rows = input.rows()?;
        if let Some(row) = last_row.filter(|&row| row >= rows) {
            return Err(invalid!(RowPastEnd, row = row, rows = rows));
        }
        Ok(Planned {
            schema: input.schema().clone(),
            effect: Effect::Cells(self.0.clone()),
            file: None,
        })
    }
}

/// Puts the columns of a table (the edited columns, whole) in place of the
/// input's; keeps the edits it was made from, to list them.
#[derive(Debug)]
pub(crate) struct Snapshot {
    pub(crate) table: Arc<Table>,
    pub(crate) edits: CellView,
}

impl Step for Snapshot {
    fn op(&self) -> Result<Op> {
        edits(&self.edits)
    }

    fn plan(&self, input: &Arc<Node>, _context: &Context) -> Result<Planned> {
        if self.table.num_rows() != input.rows()? {
            return Err(invalid!(
                RowPastEnd,
                row = self.table.num_rows(),
                rows = input.rows()?
            ));
        }
        for field in self.table.schema().fields() {
            let at = input
                .schema()
                .index_of(field.name())
                .map_err(|_| invalid!(ColumnNotFound, column = field.name()))?;
            if input.schema().field(at).data_type() != field.data_type() {
                return Err(invalid!(EditType, column = field.name()));
            }
        }
        Ok(Planned {
            schema: input.schema().clone(),
            effect: Effect::Patch(self.table.clone()),
            file: None,
        })
    }
}
