//! [`Numbers`]: the finite numbers a median or quantile is taken from.
//! They are kept in memory, then moved to stored tables a chunk at a time,
//! which go to disk past the memory budget. Quantiles of more than fit the
//! memory for one operation sort them on disk once (decision 105).

use std::sync::Arc;

use arrow::array::{AsArray, Float64Array};
use arrow::datatypes::{DataType, Field, Float64Type, Schema, SchemaRef};
use arrow::record_batch::RecordBatch;

use super::aggregate::Interpolation;
use crate::error::{Error, Result};
use crate::plan::store::Spool;
use crate::transforms::sort::{Sort, SortKey, sort_spool};

/// Numbers in no order, for quantiles.
#[derive(Debug, Clone, Default)]
pub(crate) struct Numbers {
    memory: Vec<f64>,
    stored: Option<Spool>,
    /// All of them sorted, once a quantile was taken of stored numbers.
    sorted: Option<Spool>,
}

fn schema() -> SchemaRef {
    Arc::new(Schema::new(vec![Field::new("x", DataType::Float64, false)]))
}

fn batch(xs: Vec<f64>) -> Result<RecordBatch> {
    Ok(RecordBatch::try_new(
        schema(),
        vec![Arc::new(Float64Array::from(xs))],
    )?)
}

/// The values of a batch of [`schema`].
fn floats(batch: &RecordBatch) -> &[f64] {
    batch.column(0).as_primitive::<Float64Type>().values()
}

impl Numbers {
    pub(crate) fn len(&self) -> usize {
        self.memory.len() + self.stored.as_ref().map_or(0, Spool::num_rows)
    }

    pub(crate) fn extend_from_slice(&mut self, xs: &[f64]) -> Result<()> {
        self.memory.extend_from_slice(xs);
        self.changed()
    }

    /// Adds `other`'s numbers.
    pub(crate) fn append(&mut self, other: Numbers) -> Result<()> {
        if let Some(theirs) = other.stored {
            match &mut self.stored {
                Some(mine) => mine.append(theirs)?,
                None => self.stored = Some(theirs),
            }
        }
        self.memory.extend(other.memory);
        self.changed()
    }

    /// Moves the numbers in memory to a stored table once they fill one.
    fn changed(&mut self) -> Result<()> {
        self.sorted = None;
        let bytes = self.memory.len() * size_of::<f64>();
        if bytes >= crate::memory::chunk_bytes() {
            let stored = self.stored.get_or_insert_with(|| Spool::new(schema()));
            stored.push(batch(std::mem::take(&mut self.memory))?)?;
        }
        Ok(())
    }

    /// Whether they are sorted on disk (more than fit memory, once
    /// [`Self::sort`] ran).
    pub(crate) fn on_disk(&self) -> bool {
        self.sorted.is_some()
    }

    /// Gets them ready for quantiles: back in memory when few enough,
    /// else sorted on disk once. `progress` gets the fraction sorted and
    /// returns `false` to cancel.
    pub(crate) fn sort(&mut self, progress: &mut dyn FnMut(f32) -> bool) -> Result<()> {
        let Some(stored) = &self.stored else {
            return Ok(());
        };
        if self.sorted.is_some() {
            return Ok(());
        }
        if self.len() * size_of::<f64>() <= crate::memory::work_limit() {
            let all = stored.read(0..stored.num_rows())?;
            self.memory.extend_from_slice(floats(&all));
            self.stored = None;
            return Ok(());
        }
        let mut all = stored.clone();
        all.push(batch(self.memory.clone())?)?;
        let sort = Sort {
            keys: vec![SortKey {
                column: "x".into(),
                descending: false,
                nulls_first: false,
            }],
        };
        let total = all.num_rows().max(1) as f32;
        let mut sorted = Spool::new(schema());
        // Putting them in buckets is half the work, sorting them the rest.
        for part in sort_spool(&sort, &all, &mut |f| progress(f / 2.0))? {
            sorted.push(part?)?;
            if !progress(0.5 + sorted.num_rows() as f32 / total / 2.0) {
                return Err(Error::Cancelled);
            }
        }
        sorted.store()?;
        self.sorted = Some(sorted);
        Ok(())
    }

    /// The `q` quantile (0 to 1), taken between values as `how` says;
    /// `None` without numbers.
    pub(crate) fn quantile(&mut self, q: f64, how: Interpolation) -> Result<Option<f64>> {
        self.sort(&mut |_| true)?;
        let Some(sorted) = &self.sorted else {
            return Ok(quantile(&mut self.memory, q, how));
        };
        let last = self.len() - 1;
        let at = q.clamp(0.0, 1.0) * last as f64;
        let (low, high) = (at.floor() as usize, at.ceil() as usize);
        let pair = sorted.read(low..high + 1)?;
        let pair = floats(&pair);
        Ok(Some(between(pair[0], pair[pair.len() - 1], at, low, how)))
    }

    /// Every number, after [`Self::sort`]: in memory (in no order), or
    /// read from disk in order, a batch at a time.
    pub(crate) fn for_each(&self, f: &mut dyn FnMut(&[f64])) -> Result<()> {
        let Some(sorted) = &self.sorted else {
            f(&self.memory);
            return Ok(());
        };
        const BATCH: usize = 64 * 1024;
        for start in (0..sorted.num_rows()).step_by(BATCH) {
            f(floats(&sorted.read(start..start + BATCH)?));
        }
        Ok(())
    }

    /// The numbers in memory, after [`Self::sort`] left them there.
    pub(crate) fn into_memory(self) -> Option<Vec<f64>> {
        (self.stored.is_none()).then_some(self.memory)
    }
}

/// The `q` quantile (0 to 1) of `values`, in any order (reordered, not
/// sorted).
pub(crate) fn quantile(values: &mut [f64], q: f64, how: Interpolation) -> Option<f64> {
    let last = values.len().checked_sub(1)?;
    let at = q.clamp(0.0, 1.0) * last as f64;
    let (low, high) = (at.floor() as usize, at.ceil() as usize);
    let (_, &mut below, rest) = values.select_nth_unstable_by(low, f64::total_cmp);
    let above = match high > low {
        // The next value up: the smallest of those after it.
        true => rest.iter().copied().min_by(f64::total_cmp).unwrap_or(below),
        false => below,
    };
    Some(between(below, above, at, low, how))
}

/// The value at position `at` between `below` (at `low`) and `above` (the
/// next position up, or `below` again when `at` is `low`).
fn between(below: f64, above: f64, at: f64, low: usize, how: Interpolation) -> f64 {
    match how {
        Interpolation::Linear => {
            let weight = at - low as f64;
            below * (1.0 - weight) + above * weight
        }
        Interpolation::Lower => below,
        Interpolation::Higher => above,
        Interpolation::Midpoint => (below + above) / 2.0,
        Interpolation::Nearest => match (at - low as f64).total_cmp(&0.5) {
            std::cmp::Ordering::Less => below,
            std::cmp::Ordering::Greater => above,
            std::cmp::Ordering::Equal if low.is_multiple_of(2) => below,
            std::cmp::Ordering::Equal => above,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOWS: [Interpolation; 5] = [
        Interpolation::Linear,
        Interpolation::Lower,
        Interpolation::Higher,
        Interpolation::Nearest,
        Interpolation::Midpoint,
    ];

    /// Numbers with ties, a negative zero, infinities and NaN, out of order.
    fn values() -> Vec<f64> {
        let mut xs: Vec<f64> = (0..5000)
            .map(|i| ((i * 7919) % 1013) as f64 / 7.0)
            .collect();
        xs.extend([
            -0.0,
            0.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            3.0,
            3.0,
        ]);
        xs
    }

    fn quantiles(numbers: &mut Numbers) -> Vec<Option<f64>> {
        let mut out = Vec::new();
        for how in HOWS {
            for q in [0.0, 0.1, 0.25, 0.5, 0.731, 0.999, 1.0] {
                out.push(numbers.quantile(q, how).unwrap());
            }
        }
        out
    }

    fn same(a: &[Option<f64>], b: &[Option<f64>]) -> bool {
        a.len() == b.len()
            && a.iter().zip(b).all(|(a, b)| match (a, b) {
                (Some(a), Some(b)) => a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
                (a, b) => a == b,
            })
    }

    #[test]
    fn stored_and_sorted_on_disk_give_the_same_quantiles() {
        let xs = values();
        let limits = crate::memory::TestLimits::new(None);
        let mut memory = Numbers::default();
        memory.extend_from_slice(&xs).unwrap();
        assert!(memory.stored.is_none());
        let expected = quantiles(&mut memory);

        // Chunks of 100 numbers; sorted on disk past 1000.
        limits.set(Some((8000, 800)));
        let mut pieces = Numbers::default();
        for chunk in xs.chunks(333) {
            let mut piece = Numbers::default();
            piece.extend_from_slice(chunk).unwrap();
            pieces.append(piece).unwrap();
        }
        assert!(pieces.stored.is_some());
        assert_eq!(pieces.len(), xs.len());
        let mut sorted = Vec::new();
        let (mut calls, mut cancel) = (0, |_: f32| false);
        assert!(matches!(
            pieces.clone().sort(&mut cancel),
            Err(Error::Cancelled)
        ));
        pieces
            .sort(&mut |_| {
                calls += 1;
                true
            })
            .unwrap();
        assert!(calls > 1 && pieces.on_disk());
        pieces
            .for_each(&mut |xs| sorted.extend_from_slice(xs))
            .unwrap();
        assert!(sorted.is_sorted_by(|a, b| a.total_cmp(b).is_le()));
        assert_eq!(sorted.len(), xs.len());
        let got = quantiles(&mut pieces);
        limits.set(None);
        assert!(same(&got, &expected), "{got:?}\n{expected:?}");

        // Stored, but few enough to pick from in memory.
        limits.set(Some((usize::MAX, 800)));
        let mut few = Numbers::default();
        few.extend_from_slice(&xs).unwrap();
        assert!(few.stored.is_some());
        let got = quantiles(&mut few);
        limits.set(None);
        assert!(few.stored.is_none());
        assert!(same(&got, &expected));
        assert_eq!(
            Numbers::default()
                .quantile(0.5, Interpolation::Linear)
                .unwrap(),
            None
        );
    }
}
