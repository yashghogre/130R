//! Multi-Function Display (MFD) pages and selection state.
//!
//! The MFD opens and adjusts without pausing the session. Its four pages are
//! Brakes (brake bias, brake migration), Differential (entry, mid and exit
//! lock), Energy (engine map / fuel mode) and Info (read-only status). The
//! state is `Copy` and lives in the session so replays reproduce every
//! adjustment from the canonical action bits.

/// MFD pages in cycle order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MfdPage {
    #[default]
    Brakes,
    Differential,
    Energy,
    Info,
    Pit,
}

impl MfdPage {
    /// Every page in cycle order.
    pub const ALL: [MfdPage; 5] = [
        MfdPage::Brakes,
        MfdPage::Differential,
        MfdPage::Energy,
        MfdPage::Info,
        MfdPage::Pit,
    ];

    pub fn label(self) -> &'static str {
        match self {
            MfdPage::Brakes => "Brakes",
            MfdPage::Differential => "Differential",
            MfdPage::Energy => "Energy",
            MfdPage::Info => "Info",
            MfdPage::Pit => "Pit",
        }
    }

    pub fn next(self) -> Self {
        match self {
            MfdPage::Brakes => MfdPage::Differential,
            MfdPage::Differential => MfdPage::Energy,
            MfdPage::Energy => MfdPage::Info,
            MfdPage::Info => MfdPage::Pit,
            MfdPage::Pit => MfdPage::Brakes,
        }
    }

    /// Number of selectable rows on the page (Info is read-only).
    pub fn row_count(self) -> usize {
        match self {
            MfdPage::Brakes => 2,
            MfdPage::Differential => 3,
            MfdPage::Energy => 1,
            MfdPage::Info => 0,
            MfdPage::Pit => 1,
        }
    }
}

/// Open flag, current page and selected row of the MFD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MfdState {
    pub open: bool,
    pub page: MfdPage,
    pub row: usize,
}

impl MfdState {
    /// Opens or closes the MFD overlay.
    pub fn toggle(&mut self) {
        self.open = !self.open;
    }

    /// Advances to the next page and selects its first row.
    pub fn next_page(&mut self) {
        self.page = self.page.next();
        self.row = 0;
    }

    /// Moves the selection to the row above, clamped at the top.
    pub fn select_up(&mut self) {
        self.row = self.row.saturating_sub(1);
    }

    /// Moves the selection to the row below, clamped at the last row.
    pub fn select_down(&mut self) {
        let rows = self.page.row_count();
        if rows > 0 && self.row + 1 < rows {
            self.row += 1;
        }
    }
}
