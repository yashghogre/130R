//! Shared constants for the seam-2 PTY tests: main-menu item indices in the
//! order of `MAIN_ITEMS` in `crates/cli/src/main.rs`.
#![allow(
    dead_code,
    reason = "each PTY test binary uses a subset of the shared menu constants"
)]

pub const MENU_TIME_TRIAL: usize = 0;
pub const MENU_QUICK_RACE: usize = 1;
pub const MENU_GRAND_PRIX: usize = 2;
pub const MENU_CAREER: usize = 3;
pub const MENU_MULTIPLAYER: usize = 4;
pub const MENU_RECORDS: usize = 5;
pub const MENU_SETTINGS: usize = 6;
pub const MENU_QUIT: usize = 7;
