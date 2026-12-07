//! [`Numbers`]: the finite numbers a median or quantile is taken from.
//! They are kept in memory, then moved to stored tables a chunk at a time,
//! which go to disk past the memory budget. Quantiles of more than fit the
//! memory for one operation sort them on disk once (decision 105).

use std::sync::Arc;

use arrow::array::{AsArray, Float64Array};
use arrow::datatypes::{DataType, Field, Float64Type, Schema, SchemaRef};
use arrow::record_batch::RecordBatch;

use super::aggregate::Interpolation;
use crate::error::Result;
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

    /// The `q` quantile (0 to 1), taken between values as `how` says;
    /// `None` without numbers.
    pub(crate) fn quantile(&mut self, q: f64, how: Interpolation) -> Result<Option<f64>> {
        let Some(stored) = &self.stored else {
            return Ok(quantile(&mut self.memory, q, how));
        };
        if self.len() * size_of::<f64>() <= crate::memory::work_limit() {
            // Few enough to pick from in memory: back there.
            let all = stored.read(0..stored.num_rows())?;
            self.memory.extend_from_slice(floats(&all));
            self.stored = None;
            return Ok(quantile(&mut self.memory, q, how));
        }
        let last = self.len() - 1;
        let at = q.clamp(0.0, 1.0) * last as f64;
        let (low, high) = (at.floor() as usize, at.ceil() as usize);
        let sorted = self.sorted()?;
        let pair = sorted.read(low..high + 1)?;
        let pair = floats(&pair);
        Ok(Some(between(pair[0], pair[pair.len() - 1], at, low, how)))
    }

    /// All the numbers, sorted on disk.
    fn sorted(&mut self) -> Result<&Spool> {
        if self.sorted.is_none() {
            let mut all = self.stored.clone().unwrap_or_else(|| Spool::new(schema()));
            all.push(batch(self.memory.clone())?)?;
            let sort = Sort {
                keys: vec![SortKey {
                    column: "x".into(),
                    descending: false,
                    nulls_first: false,
                }],
            };
            let mut sorted = Spool::new(schema());
            for part in sort_spool(&sort, &all, &mut |_| true)? {
                sorted.push(part?)?;
            }
            sorted.store()?;
            self.sorted = Some(sorted);
        }
        Ok(self.sorted.as_ref().expect("just sorted"))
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
        let got = quantiles(&mut pieces);
        assert!(pieces.sorted.is_some());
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
