//! Developer-only track importer for 130R.
//!
//! Pulls OpenStreetMap centrelines via Overpass (cached on disk, retrying on
//! HTTP 502), repairs and stitches them into closed loops, projects to local
//! metres, fits a closed spline, validates the length against the official
//! figure, and writes draft track packs plus a tracked report.
//!
//! This crate is a workspace tool. It is not a dependency of `engine` or
//! the `130r` game binary.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod fetch;
pub mod geo;
pub mod json;
pub mod osm;
pub mod output;
pub mod pipeline;
