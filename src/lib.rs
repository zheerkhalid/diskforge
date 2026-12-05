//! DiskForge: health, performance and details of every drive in the PC.

pub mod bench;
pub mod cli;
pub mod collect;
pub mod demo;
pub mod health;
pub mod history;
pub mod model;
pub mod monitor;
pub mod report;
pub mod selftest;
pub mod settings;
pub mod smart;
pub mod surface;
pub mod sys;
pub mod tray;
pub mod util;
pub mod ui;

#[cfg(test)]
mod fuzz_tests;
