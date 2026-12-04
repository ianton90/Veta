//! The kernels behind the operations in [`crate::ops`]: casting, filling,
//! sorting, splitting, text changes and nested values. New transformations
//! (scaling, finding duplicates, …) go in their own files here.

pub mod cast;
pub mod fill;
pub mod nested;
pub mod sort;
pub mod split;
pub mod text;
