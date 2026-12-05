//! The window.

mod app;
pub mod bidi;
pub mod charts;
mod drive;
mod overview;
mod pages;
mod perf;
pub mod theme;
mod tools;
pub mod widgets;

pub use app::{run, Options, Tab};
