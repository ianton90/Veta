//! A Parquet file's statistics by page (its page index) and reading only
//! some rows of a row group, so a filter skips pages that can't hold rows
//! it keeps (#218).

use std::ops::Range;

use arrow::array::{Array, ArrayRef, RecordBatch, UInt32Array, UInt64Array};
use arrow::datatypes::SchemaRef;
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::statistics::StatisticsConverter;
use parquet::arrow::arrow_reader::{ParquetRecordBatchReaderBuilder, RowSelection, RowSelector};
use parquet::file::metadata::page_index::PageIndexProvider;
use parquet::file::metadata::{ParquetMetaData, RowGroupMetaData};

use super::CHUNK_ROWS;
use super::paged::{GroupSpan, PagedSource};
use crate::error::Result;
use crate::expr::{ColumnStats, Groups};

/// The file's rows in groups as small as the pages of `names` allow, with
/// their statistics. Columns of different pages split each other's: a
/// group lies in one page of each column, and has that page's lowest and
/// highest value (its null and NaN counts only where it is the whole page,
/// or they are none). Columns without a page index count by row group.
pub(super) fn groups(metadata: &ParquetMetaData, schema: &SchemaRef, names: &[String]) -> Groups {
    let row_groups = metadata.row_groups();
    let mut start = 0usize;
    let group_rows: Vec<Range<usize>> = row_groups
        .iter()
        .map(|g| {
            // Saturating, as the rest of the paged source (#280).
            let end = start.saturating_add(usize::try_from(g.num_rows()).unwrap_or(0));
            let rows = start..end;
            start = end;
            rows
        })
        .collect();
    let all: Vec<usize> = (0..row_groups.len()).collect();
    let parquet = metadata.file_metadata().schema_descr();
    let mut by_column = Vec::new();
    for name in names {
        let Ok(stats) = StatisticsConverter::try_new(name, schema, parquet) else {
            continue;
        };
        let pages = metadata
            .page_index()
            .and_then(|index| pages(&stats, index.as_ref(), row_groups, &all, start));
        let found = pages.or_else(|| {
            let stats = ColumnStats {
                min: stats.row_group_mins(row_groups).ok()?,
                max: stats.row_group_maxes(row_groups).ok()?,
                nulls: stats.row_group_null_counts(row_groups).ok()?,
                nans: stats.row_group_nan_counts(row_groups).ok()?,
            };
            Some((group_rows.clone(), stats))
        });
        if let Some((ranges, stats)) = found {
            by_column.push((name.clone(), ranges, stats));
        }
    }
    let mut bounds: Vec<usize> = group_rows.iter().map(|r| r.start).collect();
    bounds.push(start);
    for (_, ranges, _) in &by_column {
        bounds.extend(ranges.iter().map(|r| r.start));
    }
    bounds.sort_unstable();
    bounds.dedup();
    let rows: Vec<Range<usize>> = bounds.windows(2).map(|w| w[0]..w[1]).collect();
    let columns = by_column
        .into_iter()
        .filter_map(|(name, ranges, stats)| Some((name, split(&rows, &ranges, &stats)?)))
        .collect();
    Groups {
        rows,
        columns,
        moved: None,
    }
}

/// A column's pages, in rows of the file (all `rows` of them), with their
/// statistics; `None` when the file has no page index for it.
fn pages(
    stats: &StatisticsConverter,
    index: &dyn PageIndexProvider,
    row_groups: &[RowGroupMetaData],
    all: &[usize],
    rows: usize,
) -> Option<(Vec<Range<usize>>, ColumnStats)> {
    if !index.has_column_indexes() || !index.has_offset_indexes() {
        return None;
    }
    let counts = stats.data_page_row_counts(index, row_groups, all).ok()??;
    let stats = ColumnStats {
        min: stats.data_page_mins(index, all).ok()?,
        max: stats.data_page_maxes(index, all).ok()?,
        nulls: stats.data_page_null_counts(index, all).ok()?,
        nans: stats.data_page_nan_counts(index, all).ok()?,
    };
    let n = counts.len();
    if counts.null_count() > 0
        || [
            stats.min.len(),
            stats.max.len(),
            stats.nulls.len(),
            stats.nans.len(),
        ] != [n; 4]
    {
        return None;
    }
    // No page ranges when the counts don't add up (#280).
    let mut start = 0usize;
    let ranges: Vec<Range<usize>> = counts
        .values()
        .iter()
        .map(|&c| {
            let end = start.checked_add(usize::try_from(c).ok()?)?;
            let range = start..end;
            start = end;
            Some(range)
        })
        .collect::<Option<_>>()?;
    (start == rows).then_some((ranges, stats))
}

/// The statistics of `ranges` (covering the same rows as `rows`) for each
/// of `rows`, each within one of them.
fn split(
    rows: &[Range<usize>],
    ranges: &[Range<usize>],
    stats: &ColumnStats,
) -> Option<ColumnStats> {
    let from: Vec<usize> = rows
        .iter()
        .map(|r| {
            ranges
                .partition_point(|p| p.start <= r.start)
                .saturating_sub(1)
        })
        .collect();
    let index = UInt32Array::from_iter_values(from.iter().map(|&i| i as u32));
    let take = |a: &ArrayRef| arrow::compute::take(a, &index, None).ok();
    // A count holds for part of a page only when it is none.
    let counts = |a: &UInt64Array| -> UInt64Array {
        rows.iter()
            .zip(&from)
            .map(|(r, &i)| {
                let count = a.is_valid(i).then(|| a.value(i))?;
                (count == 0 || ranges.get(i) == Some(r)).then_some(count)
            })
            .collect()
    };
    Some(ColumnStats {
        min: take(&stats.min)?,
        max: take(&stats.max)?,
        nulls: counts(&stats.nulls),
        nans: counts(&stats.nans),
    })
}

impl PagedSource {
    /// Rows `runs` (sorted, apart, within row group `group`) of the
    /// columns at `columns`, read with the pages between them skipped and
    /// not kept in the cache; `None` when no other handle on the file can
    /// be opened.
    pub(super) fn decode_runs(
        &self,
        group: &GroupSpan,
        runs: &[Range<usize>],
        columns: &[usize],
    ) -> Result<Option<Vec<RecordBatch>>> {
        let Some(handle) = self.reopen() else {
            return Ok(None);
        };
        let mut selectors = Vec::with_capacity(2 * runs.len() + 1);
        let mut at = group.start;
        for run in runs {
            if run.start > at {
                selectors.push(RowSelector::skip(run.start - at));
            }
            selectors.push(RowSelector::select(run.len()));
            at = run.end;
        }
        let end = group.start.saturating_add(group.rows);
        if at < end {
            selectors.push(RowSelector::skip(end - at));
        }
        let descr = self.metadata.metadata().file_metadata().schema_descr();
        let mask = ProjectionMask::roots(descr, columns.iter().copied());
        let reader =
            ParquetRecordBatchReaderBuilder::new_with_metadata(handle, self.metadata.clone())
                .with_row_groups(vec![group.row_group])
                .with_row_selection(RowSelection::from(selectors))
                .with_batch_size(CHUNK_ROWS)
                .with_projection(mask)
                .build()?;
        Ok(Some(reader.collect::<std::result::Result<_, _>>()?))
    }
}
