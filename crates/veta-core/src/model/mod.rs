//! File metadata and the settings Parquet files are written with.

mod metadata;

pub use metadata::{
    ColumnSettings, Compression, Encoding, FileInfo, FileMetadata, FormatVersion, KeyValue,
    RowGroupInfo, StatisticsLevel, WriterSettings,
};
