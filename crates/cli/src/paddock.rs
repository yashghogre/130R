//! Paddock UI: the shared terminal shell, palette, layout and widgets for
//! every screen shown before a session starts.
//!
//! Every menu stays real terminal text drawn into the Textmode cell grid, so
//! it works identically in the 3D view and Textmode, in 24-bit colour and the
//! 256-colour fallback. Wide terminals get a two-column layout (menu plus an
//! info card); narrow or short terminals get a single column that stays fully
//! usable at 80×24.

use std::env;

use engine::car::WeatherPreset;
use engine::track::TrackGeometry;

use crate::gamepad;
use crate::textmode::{
    Grid, INK_ACCENT, INK_BAD, INK_DEFAULT, INK_DIM, INK_GOOD, INK_LABEL, INK_VALUE, Ink, TrackMap,
};

/// Product wordmark.
pub const WORDMARK: &str = "130R";
/// Product tagline (replaces the old F1 tagline so no F1 mark appears).
pub const TAGLINE: &str = "Terminal Formula Racing";
/// Environment variable that skips the launch splash when set to `1`.
pub const SKIP_SPLASH_ENV: &str = "130R_SKIP_SPLASH";
/// Minimum columns for the two-column wide layout.
pub const WIDE_MIN_COLS: usize = 108;
/// Minimum rows for the two-column wide layout.
pub const WIDE_MIN_ROWS: usize = 22;
/// Rows from which the shell adds rules around header and footer.
pub const ROOMY_ROWS: usize = 26;
/// Width of the menu column in the wide main-menu hub.
pub const MAIN_MENU_LEFT_W: usize = 48;
/// Gap in columns between two wide-layout columns.
pub const COLUMN_GAP: usize = 2;
/// Narrowest right-hand card the wide layout accepts.
pub const MIN_CARD_WIDTH: usize = 38;
/// Launch splash frame duration, milliseconds.
pub const SPLASH_FRAME_MS: u64 = 80;
/// Launch splash frames (12 × 80 ms ≈ 0.96 s).
pub const SPLASH_FRAMES: u32 = 12;
/// Text on the splash card that tells the player any key skips it.
pub const SPLASH_SKIP_HINT: &str = "Press any key to skip";

/// Selection bar background: deep racing red (xterm 160 in the 256 fallback).
pub const INK_SELECT_BG: Ink = Ink {
    r: 190,
    g: 28,
    b: 36,
    c256: 160,
};
/// Foreground on the selection bar and the wordmark chip.
pub const INK_SELECT_FG: Ink = Ink {
    r: 255,
    g: 255,
    b: 255,
    c256: 231,
};
/// Panel border ink: muted blue-grey (xterm 60 in the 256 fallback).
pub const INK_BORDER: Ink = Ink {
    r: 86,
    g: 100,
    b: 120,
    c256: 60,
};

/// Big six-row 130R wordmark for the launch splash (34 columns wide).
pub const WORDMARK_ART: [&str; 6] = [
    r" ██╗ ██████╗  ██████╗ ██████╗ ",
    r"██╔╝ ╚════██╗ ██╔══██╗██╔══██╗",
    r"██║   █████╔╝ ██║  ██║██████╔╝",
    r"██║   ╚═══██╗ ██║  ██║██╔══██╗",
    r"╚██████╗██████╔╝╚██████╔╝██║  ██║",
    r" ╚═════╝╚═════╝  ╚═════╝ ╚═╝  ╚═╝",
];

/// One coloured line of text in a panel, card or note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextLine {
    pub text: String,
    pub ink: Ink,
    pub bold: bool,
}

impl TextLine {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ink: INK_VALUE,
            bold: false,
        }
    }

    pub fn dim(text: impl Into<String>) -> Self {
        Self::with_ink(text, INK_DIM)
    }

    pub fn accent(text: impl Into<String>) -> Self {
        Self::with_ink(text, INK_ACCENT)
    }

    pub fn good(text: impl Into<String>) -> Self {
        Self::with_ink(text, INK_GOOD)
    }

    pub fn warn(text: impl Into<String>) -> Self {
        Self::with_ink(text, INK_ACCENT)
    }

    pub fn with_ink(text: impl Into<String>, ink: Ink) -> Self {
        Self {
            text: text.into(),
            ink,
            bold: false,
        }
    }

    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
}

/// A row in a Paddock list panel; `section` draws a group header above it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub section: Option<&'static str>,
    pub text: String,
}

impl MenuItem {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            section: None,
            text: text.into(),
        }
    }

    pub fn with_section(section: &'static str, text: impl Into<String>) -> Self {
        Self {
            section: Some(section),
            text: text.into(),
        }
    }
}

/// Player details in the shell header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeaderProfile<'a> {
    pub name: &'a str,
    pub team: &'a str,
    pub team_ink: Ink,
    pub sound_on: bool,
}

/// Mini track map drawn from a loaded track pack in an info card.
#[derive(Debug, Clone, Copy)]
pub struct MiniMap<'a> {
    pub track: &'a TrackGeometry,
    pub weather: WeatherPreset,
    /// Preferred map height in rows; the card shrinks it if space is tight.
    pub rows: usize,
}

/// Right-hand info card: title, optional mini map and coloured text lines.
#[derive(Debug, Clone)]
pub struct SideCard<'a> {
    pub title: String,
    pub map: Option<MiniMap<'a>>,
    pub lines: Vec<TextLine>,
}

impl<'a> SideCard<'a> {
    pub fn new(title: impl Into<String>, lines: Vec<TextLine>) -> Self {
        Self {
            title: title.into(),
            map: None,
            lines,
        }
    }

    pub fn with_map(
        mut self,
        track: &'a TrackGeometry,
        weather: WeatherPreset,
        rows: usize,
    ) -> Self {
        self.map = Some(MiniMap {
            track,
            weather,
            rows,
        });
        self
    }
}

/// One selection-page screen: title, context lines, a list panel with a red
/// selection bar, description, notes, message and a contextual side card.
pub struct SelectionPage<'a> {
    pub title: String,
    pub panel_title: &'a str,
    pub note: Option<TextLine>,
    pub context: Vec<TextLine>,
    pub items: Vec<MenuItem>,
    pub selected: usize,
    pub description: Vec<TextLine>,
    pub notes: Vec<TextLine>,
    pub message: Option<TextLine>,
    pub card: Option<SideCard<'a>>,
    pub hints: String,
    pub narrow_hints: Option<String>,
}

/// Result of drawing the shell: the body rectangle and the active layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shell {
    pub body: Rect,
    pub wide: bool,
    pub roomy: bool,
}

/// A cell rectangle in the terminal grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    pub const fn new(x: usize, y: usize, w: usize, h: usize) -> Self {
        Self { x, y, w, h }
    }

    pub const fn right(self) -> usize {
        self.x + self.w
    }

    pub const fn bottom(self) -> usize {
        self.y + self.h
    }

    pub const fn is_empty(self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// Interior rectangle inside a one-cell border.
    pub fn inner(self) -> Self {
        if self.w < 2 || self.h < 2 {
            return Self::default();
        }
        Self::new(self.x + 1, self.y + 1, self.w - 2, self.h - 2)
    }
}

/// True when the terminal gets the two-column wide layout.
pub fn is_wide(cols: usize, rows: usize) -> bool {
    cols >= WIDE_MIN_COLS && rows >= WIDE_MIN_ROWS
}

/// True when `130R_SKIP_SPLASH=1` is set.
pub fn skip_splash() -> bool {
    env::var(SKIP_SPLASH_ENV).is_ok_and(|value| value == "1")
}

/// The right-hand column of the wide main menu: the Textmode info card, or the
/// 3D showroom hero while it is active.
pub fn showroom_rect(shell: &Shell) -> Option<Rect> {
    if !shell.wide || shell.body.w < MAIN_MENU_LEFT_W + COLUMN_GAP + MIN_CARD_WIDTH {
        return None;
    }
    Some(Rect::new(
        shell.body.x + MAIN_MENU_LEFT_W + COLUMN_GAP,
        shell.body.y,
        shell.body.w - MAIN_MENU_LEFT_W - COLUMN_GAP,
        shell.body.h,
    ))
}

/// Width of the welcome panel in the wide first-run layout.
pub const FIRST_RUN_PANEL_W: usize = 62;

/// The right-hand column of the wide first-run welcome: the `PLAYER PROFILE`
/// card, or the 3D showroom hero while it is active. Narrow layouts have no
/// right column and return `None`.
pub fn first_run_rect(shell: &Shell) -> Option<Rect> {
    let body = shell.body;
    if !shell.wide || body.is_empty() {
        return None;
    }
    let panel_w = FIRST_RUN_PANEL_W.min(body.w.saturating_sub(COLUMN_GAP + MIN_CARD_WIDTH));
    let x = body.x + panel_w + COLUMN_GAP;
    let w = body.right().saturating_sub(x);
    if w < MIN_CARD_WIDTH {
        return None;
    }
    Some(Rect::new(x, body.y, w, body.h))
}

/// Draws the shared shell (header, rules and footer hints) and returns the
/// body rectangle. `hints` must already fit the terminal width.
pub fn begin(
    grid: &mut Grid,
    cols: usize,
    rows: usize,
    profile: Option<&HeaderProfile>,
    hints: &str,
) -> Shell {
    let wide = is_wide(cols, rows);
    let roomy = rows >= ROOMY_ROWS;
    let mut header_rows = 1;

    // Wordmark chip (with breathing space when the terminal is wide enough).
    let chip = if cols >= 84 { " 130R " } else { WORDMARK };
    let mut x = 0usize;
    for ch in chip.chars() {
        grid.put_bg(x, 0, ch, INK_SELECT_FG, INK_SELECT_BG, true);
        x += 1;
    }
    let tag_col = x + 1;
    let tag_written = put_clipped(
        grid,
        tag_col,
        0,
        cols.saturating_sub(tag_col),
        TAGLINE,
        INK_LABEL,
        true,
    );
    let left_end = tag_col + tag_written;

    if let Some(profile) = profile {
        let sound = if profile.sound_on {
            "Sound: On"
        } else {
            "Sound: Off"
        };
        let sound_ink = if profile.sound_on { INK_GOOD } else { INK_DIM };
        let name_len = profile.name.chars().count();
        let team_len = profile.team.chars().count();
        let sound_len = sound.chars().count();
        // Wide headers keep the "Player profile:" label; narrow ones drop it
        // so the whole line fits 80 columns without wrapping.
        let labelled_len =
            "Player profile: ".chars().count() + name_len + 2 + 2 + team_len + 2 + sound_len;
        let compact_len = name_len + 2 + 2 + team_len + 2 + sound_len;
        if cols >= left_end + 1 + labelled_len {
            let start = cols - labelled_len;
            let start = draw_profile_parts(
                grid,
                start,
                0,
                cols,
                profile,
                Some("Player profile: "),
                sound,
                sound_ink,
            );
            let _ = start;
        } else if cols >= left_end + 1 + compact_len {
            let start = cols - compact_len;
            draw_profile_parts(grid, start, 0, cols, profile, None, sound, sound_ink);
        } else if cols >= compact_len + 2 {
            let start = cols - 1 - compact_len;
            draw_profile_parts(grid, start, 1, cols, profile, None, sound, sound_ink);
            header_rows = 2;
        } else {
            put_clipped(grid, 0, 1, cols, profile.name, INK_VALUE, true);
            header_rows = 2;
        }
    }

    let mut top = header_rows;
    if roomy && top < rows {
        rule_row(grid, top, cols, INK_BORDER);
        top += 1;
    }
    let footer_y = rows.saturating_sub(1);
    let bottom = if roomy {
        if footer_y > top {
            rule_row(grid, footer_y - 1, cols, INK_BORDER);
        }
        footer_y.saturating_sub(1)
    } else {
        footer_y
    };
    if footer_y >= top && cols > 2 && !hints.is_empty() {
        let hints = gamepad::menu_hints(hints);
        put_clipped(grid, 1, footer_y, cols - 2, &hints, INK_LABEL, false);
    }
    let body = Rect::new(
        1.min(cols.saturating_sub(1)),
        top,
        cols.saturating_sub(2),
        bottom.saturating_sub(top),
    );
    Shell { body, wide, roomy }
}

#[allow(
    clippy::too_many_arguments,
    reason = "draws the header profile parts with their colours and start column"
)]
fn draw_profile_parts(
    grid: &mut Grid,
    mut x: usize,
    row: usize,
    cols: usize,
    profile: &HeaderProfile,
    label: Option<&str>,
    sound: &str,
    sound_ink: Ink,
) -> usize {
    if let Some(label) = label {
        x += put_clipped(
            grid,
            x,
            row,
            cols.saturating_sub(x),
            label,
            INK_LABEL,
            false,
        );
    }
    x += put_clipped(
        grid,
        x,
        row,
        cols.saturating_sub(x),
        profile.name,
        INK_VALUE,
        true,
    );
    x = (x + 2).min(cols);
    if x < cols {
        grid.put(x, row, '■', profile.team_ink, true);
        x += 1;
    }
    if x < cols {
        grid.put(x, row, ' ', INK_DEFAULT, false);
        x += 1;
    }
    x += put_clipped(
        grid,
        x,
        row,
        cols.saturating_sub(x),
        profile.team,
        INK_VALUE,
        false,
    );
    x = (x + 2).min(cols);
    x += put_clipped(grid, x, row, cols.saturating_sub(x), sound, sound_ink, true);
    x
}

/// Writes a single-line horizontal rule in `ink`.
pub fn rule_row(grid: &mut Grid, row: usize, cols: usize, ink: Ink) {
    for col in 0..cols {
        grid.put(col, row, '─', ink, false);
    }
}

/// Writes `text` clipped to `max_w` cells starting at (`x`, `y`); returns the
/// number of cells used.
pub fn put_clipped(
    grid: &mut Grid,
    x: usize,
    y: usize,
    max_w: usize,
    text: &str,
    ink: Ink,
    bold: bool,
) -> usize {
    put_styled(grid, x, y, max_w, text, ink, bold, None)
}

#[allow(
    clippy::too_many_arguments,
    reason = "one internal writer for foreground, bold, background and clipping"
)]
fn put_styled(
    grid: &mut Grid,
    x: usize,
    y: usize,
    max_w: usize,
    text: &str,
    ink: Ink,
    bold: bool,
    bg: Option<Ink>,
) -> usize {
    let mut used = 0usize;
    for ch in text.chars() {
        if ch.is_control() {
            continue;
        }
        if used >= max_w {
            break;
        }
        match bg {
            Some(bg) => grid.put_bg(x + used, y, ch, ink, bg, bold),
            None => grid.put(x + used, y, ch, ink, bold),
        }
        used += 1;
    }
    used
}

/// Word-wraps `text` on spaces to at most `width` cells per line. Words longer
/// than `width` are hard-split so nothing is lost.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        let mut line_width = 0usize;
        for word in paragraph.split_whitespace() {
            let word_width = word.chars().count();
            if line_width == 0 {
                if word_width <= width {
                    line.push_str(word);
                    line_width = word_width;
                } else {
                    let mut chunk = String::new();
                    let mut chunk_width = 0usize;
                    for ch in word.chars() {
                        chunk.push(ch);
                        chunk_width += 1;
                        if chunk_width == width {
                            lines.push(std::mem::take(&mut chunk));
                            chunk_width = 0;
                        }
                    }
                    if !chunk.is_empty() {
                        line = chunk;
                        line_width = chunk_width;
                    }
                }
            } else if line_width + 1 + word_width <= width {
                line.push(' ');
                line.push_str(word);
                line_width += 1 + word_width;
            } else {
                lines.push(std::mem::take(&mut line));
                line_width = 0;
                if word_width <= width {
                    line.push_str(word);
                    line_width = word_width;
                } else {
                    let mut chunk = String::new();
                    let mut chunk_width = 0usize;
                    for ch in word.chars() {
                        chunk.push(ch);
                        chunk_width += 1;
                        if chunk_width == width {
                            lines.push(std::mem::take(&mut chunk));
                            chunk_width = 0;
                        }
                    }
                    if !chunk.is_empty() {
                        line = chunk;
                        line_width = chunk_width;
                    }
                }
            }
        }
        lines.push(line);
    }
    lines
}

/// Draws a panel without a bottom border so tall tables fit short terminals;
/// returns the interior rectangle (width − 2, height − 1).
pub fn open_panel(grid: &mut Grid, rect: Rect, title: &str) -> Rect {
    if rect.is_empty() {
        return Rect::default();
    }
    for row in rect.y..rect.bottom() {
        for col in rect.x..rect.right() {
            grid.put(col, row, ' ', INK_DEFAULT, false);
        }
    }
    if rect.w < 2 {
        return Rect::default();
    }
    let x0 = rect.x;
    let x1 = rect.right() - 1;
    let y0 = rect.y;
    let y1 = rect.bottom() - 1;
    for col in x0 + 1..x1 {
        grid.put(col, y0, '─', INK_BORDER, false);
    }
    for row in y0 + 1..=y1 {
        grid.put(x0, row, '│', INK_BORDER, false);
        grid.put(x1, row, '│', INK_BORDER, false);
    }
    grid.put(x0, y0, '╭', INK_BORDER, false);
    grid.put(x1, y0, '╮', INK_BORDER, false);
    if !title.is_empty() && rect.w >= 8 {
        let max_title = rect.w - 6;
        let shown: String = title.chars().take(max_title).collect();
        let decorated = format!(" {shown} ");
        put_clipped(
            grid,
            x0 + 2,
            y0,
            max_title + 2,
            &decorated,
            INK_ACCENT,
            true,
        );
    }
    Rect::new(rect.x + 1, rect.y + 1, rect.w - 2, rect.h.saturating_sub(1))
}

/// Draws a horizontal tab strip: the active tab is bold amber, others dim.
pub fn tabs_row(
    grid: &mut Grid,
    x: usize,
    y: usize,
    width: usize,
    tabs: &[&str],
    active: usize,
) -> usize {
    let mut used = 0usize;
    for (index, tab) in tabs.iter().enumerate() {
        let label = if index == active {
            format!("● {tab}")
        } else {
            format!("○ {tab}")
        };
        if index > 0 {
            if used + 3 > width {
                break;
            }
            used += put_clipped(grid, x + used, y, width - used, " · ", INK_DIM, false);
        }
        let ink = if index == active { INK_ACCENT } else { INK_DIM };
        used += put_clipped(
            grid,
            x + used,
            y,
            width.saturating_sub(used),
            &label,
            ink,
            index == active,
        );
    }
    used
}

/// Draws a bordered panel, clearing its interior, and returns the interior.
/// A non-empty `title` is embedded in the top border.
pub fn panel(grid: &mut Grid, rect: Rect, title: &str) -> Rect {
    if rect.is_empty() {
        return Rect::default();
    }
    for row in rect.y..rect.bottom() {
        for col in rect.x..rect.right() {
            grid.put(col, row, ' ', INK_DEFAULT, false);
        }
    }
    if rect.w < 2 || rect.h < 2 {
        return Rect::default();
    }
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.right() - 1;
    let y1 = rect.bottom() - 1;
    for col in x0 + 1..x1 {
        grid.put(col, y0, '─', INK_BORDER, false);
        grid.put(col, y1, '─', INK_BORDER, false);
    }
    for row in y0 + 1..y1 {
        grid.put(x0, row, '│', INK_BORDER, false);
        grid.put(x1, row, '│', INK_BORDER, false);
    }
    grid.put(x0, y0, '╭', INK_BORDER, false);
    grid.put(x1, y0, '╮', INK_BORDER, false);
    grid.put(x0, y1, '╰', INK_BORDER, false);
    grid.put(x1, y1, '╯', INK_BORDER, false);
    if !title.is_empty() && rect.w >= 8 {
        let max_title = rect.w - 6;
        let shown: String = title.chars().take(max_title).collect();
        let decorated = format!(" {shown} ");
        put_clipped(
            grid,
            x0 + 2,
            y0,
            max_title + 2,
            &decorated,
            INK_ACCENT,
            true,
        );
    }
    rect.inner()
}

/// Draws a text input field row: blue-grey bar, `> input` in bold white and a
/// block cursor.
pub fn input_field(grid: &mut Grid, x: usize, y: usize, width: usize, input: &str) {
    for col in x..x + width {
        grid.put_bg(col, y, ' ', INK_SELECT_FG, INK_BORDER, false);
    }
    if width == 0 || y >= grid.rows() {
        return;
    }
    let shown = format!("> {input}");
    let written = put_styled(
        grid,
        x + 1,
        y,
        width.saturating_sub(1),
        &shown,
        INK_SELECT_FG,
        true,
        Some(INK_BORDER),
    );
    let cursor = x + 1 + written;
    if written < width.saturating_sub(1) && cursor < grid.cols() {
        grid.put_bg(cursor, y, '█', INK_ACCENT, INK_BORDER, true);
    }
}

/// Draws a text input field for long single-line input (tickets, addresses):
/// same styling as [`input_field`] but shows the tail of the input so the
/// cursor and the latest pasted characters stay visible (horizontal tail
/// scroll).
pub fn input_field_tail(grid: &mut Grid, x: usize, y: usize, width: usize, input: &str) {
    for col in x..x + width {
        grid.put_bg(col, y, ' ', INK_SELECT_FG, INK_BORDER, false);
    }
    if width < 5 || y >= grid.rows() {
        return;
    }
    let capacity = width - 4;
    let chars: Vec<char> = input.chars().collect();
    let start = chars.len().saturating_sub(capacity);
    let shown: String = chars[start..].iter().collect();
    let line = format!("> {shown}");
    let written = put_styled(
        grid,
        x + 1,
        y,
        width.saturating_sub(1),
        &line,
        INK_SELECT_FG,
        true,
        Some(INK_BORDER),
    );
    let cursor = x + 1 + written;
    if cursor < x + width - 1 && cursor < grid.cols() {
        grid.put_bg(cursor, y, '█', INK_ACCENT, INK_BORDER, true);
    }
}

/// Draws a screen title row: red block, bold title text and a trailing rule.
pub fn title_row(grid: &mut Grid, x: usize, y: usize, width: usize, title: &str) {
    if width == 0 || y >= grid.rows() || x >= grid.cols() {
        return;
    }
    grid.put_bg(x, y, '▌', INK_SELECT_FG, INK_SELECT_BG, true);
    let title_max = width.saturating_sub(2);
    let written = put_clipped(grid, x + 2, y, title_max, title, INK_VALUE, true);
    let rule_start = (x + 2 + written + 1).min(x + width);
    for col in rule_start..x + width {
        grid.put(col, y, '─', INK_BORDER, false);
    }
}

/// Draws a group header row (`DRIVE`, `GARAGE`, ...) inside a panel.
pub fn section_row(grid: &mut Grid, x: usize, y: usize, width: usize, title: &str) {
    if width == 0 || y >= grid.rows() || x >= grid.cols() {
        return;
    }
    grid.put(x, y, '▎', INK_SELECT_BG, true);
    let written = put_clipped(
        grid,
        x + 2,
        y,
        width.saturating_sub(2),
        title,
        INK_ACCENT,
        true,
    );
    let rule_start = (x + 2 + written + 1).min(x + width);
    for col in rule_start..x + width {
        grid.put(col, y, '─', INK_BORDER, false);
    }
}

/// Fills a row with the red selection bar and writes `> text` in bold white.
pub fn selection_bar(grid: &mut Grid, x: usize, y: usize, width: usize, text: &str) {
    for col in x..x + width {
        grid.put_bg(col, y, ' ', INK_SELECT_FG, INK_SELECT_BG, false);
    }
    if width == 0 || y >= grid.rows() {
        return;
    }
    let shown = format!("> {text}");
    put_styled(
        grid,
        x + 1,
        y,
        width.saturating_sub(1),
        &shown,
        INK_SELECT_FG,
        true,
        Some(INK_SELECT_BG),
    );
}

/// Draws coloured, word-wrapped lines from (`x`, `y`) down to `bottom`;
/// returns the next free row.
pub fn draw_wrapped(
    grid: &mut Grid,
    x: usize,
    mut y: usize,
    width: usize,
    bottom: usize,
    lines: &[TextLine],
) -> usize {
    for line in lines {
        if line.text.is_empty() {
            if y < bottom {
                y += 1;
            }
            continue;
        }
        if line.text.chars().count() <= width {
            if y >= bottom {
                return y;
            }
            put_clipped(grid, x, y, width, &line.text, line.ink, line.bold);
            y += 1;
            continue;
        }
        for wrapped in wrap_text(&line.text, width) {
            if y >= bottom {
                return y;
            }
            put_clipped(grid, x, y, width, &wrapped, line.ink, line.bold);
            y += 1;
        }
    }
    y
}

/// Draws the right-hand info card: optional mini track map on top, then the
/// wrapped text lines.
pub fn draw_side_card(grid: &mut Grid, rect: Rect, card: &SideCard) {
    if rect.w < 4 || rect.h < 3 {
        return;
    }
    let inner = panel(grid, rect, &card.title);
    if inner.is_empty() {
        return;
    }
    let mut wrapped: Vec<TextLine> = Vec::new();
    for line in &card.lines {
        if line.text.chars().count() <= inner.w {
            wrapped.push(line.clone());
            continue;
        }
        for text in wrap_text(&line.text, inner.w) {
            wrapped.push(TextLine {
                text,
                ink: line.ink,
                bold: line.bold,
            });
        }
    }
    let mut y = inner.y;
    if let Some(map) = &card.map {
        let reserved = wrapped.len() + usize::from(!wrapped.is_empty());
        let map_rows = map.rows.min(inner.h.saturating_sub(reserved));
        if map_rows >= 3 {
            let drawn = TrackMap::mini(map.track, inner.w, map_rows, map.weather);
            drawn.blit_at(grid, inner.x, inner.y);
            y += map_rows;
            if y < inner.bottom() && !wrapped.is_empty() {
                y += 1;
            }
        }
    }
    for line in wrapped {
        if y >= inner.bottom() {
            break;
        }
        put_clipped(grid, inner.x, y, inner.w, &line.text, line.ink, line.bold);
        y += 1;
    }
}

/// Lays out and draws a selection page (shell, title, context, list panel,
/// description, notes, message and side card).
pub fn draw_selection(
    grid: &mut Grid,
    cols: usize,
    rows: usize,
    profile: Option<&HeaderProfile>,
    page: &SelectionPage,
) {
    let wide = is_wide(cols, rows);
    let hints = if wide {
        page.hints.as_str()
    } else {
        page.narrow_hints.as_deref().unwrap_or(page.hints.as_str())
    };
    let shell = begin(grid, cols, rows, profile, hints);
    let body = shell.body;
    if body.is_empty() {
        return;
    }
    let mut y = body.y;
    if !page.title.is_empty() && y < body.bottom() {
        title_row(grid, body.x, y, body.w, &page.title);
        y += 1;
    }
    if let Some(note) = &page.note {
        y = draw_wrapped(
            grid,
            body.x + 1,
            y,
            body.w.saturating_sub(1),
            body.bottom(),
            std::slice::from_ref(note),
        );
    }
    for line in &page.context {
        if y >= body.bottom() {
            break;
        }
        put_clipped(
            grid,
            body.x + 1,
            y,
            body.w.saturating_sub(1),
            &line.text,
            line.ink,
            line.bold,
        );
        y += 1;
    }

    let item_rows: usize = page
        .items
        .iter()
        .map(|item| 1 + usize::from(item.section.is_some()))
        .sum();
    let item_needed = page
        .items
        .iter()
        .map(|item| item.text.chars().count() + 3)
        .max()
        .unwrap_or(0);
    let available = body.bottom().saturating_sub(y);
    let panel_h = (item_rows + 2).min(available);
    if panel_h < 2 {
        return;
    }
    let panel_w = if wide {
        let max_left = body.w.saturating_sub(COLUMN_GAP + MIN_CARD_WIDTH);
        (item_needed + 2)
            .max(MAIN_MENU_LEFT_W)
            .min(max_left.max(item_needed + 2))
            .min(body.w)
    } else {
        body.w
    };
    let panel_rect = Rect::new(body.x, y, panel_w, panel_h);
    let inner = panel(grid, panel_rect, page.panel_title);
    let mut item_y = inner.y;
    for (index, item) in page.items.iter().enumerate() {
        if item_y >= inner.bottom() {
            break;
        }
        if let Some(section) = item.section {
            section_row(grid, inner.x, item_y, inner.w, section);
            item_y += 1;
            if item_y >= inner.bottom() {
                break;
            }
        }
        if index == page.selected {
            selection_bar(grid, inner.x, item_y, inner.w, &item.text);
        } else {
            let row = format!("   {}", item.text);
            put_clipped(grid, inner.x, item_y, inner.w, &row, INK_VALUE, false);
        }
        item_y += 1;
    }

    let left_width = panel_w.saturating_sub(2).max(1);
    let mut left_y = panel_rect.bottom();
    if wide {
        left_y += 1;
    }
    left_y = draw_wrapped(
        grid,
        body.x,
        left_y,
        left_width,
        body.bottom(),
        &page.description,
    );
    if !page.notes.is_empty() && left_y < body.bottom() {
        if wide {
            left_y += 1;
        }
        left_y = draw_wrapped(grid, body.x, left_y, left_width, body.bottom(), &page.notes);
    }
    if let Some(message) = &page.message {
        if left_y < body.bottom() && wide {
            left_y += 1;
        }
        draw_wrapped(
            grid,
            body.x,
            left_y,
            left_width,
            body.bottom(),
            std::slice::from_ref(message),
        );
        left_y = body.bottom();
    }

    if let Some(card) = &page.card {
        if wide {
            if panel_w + COLUMN_GAP < body.w {
                let rect = Rect::new(
                    body.x + panel_w + COLUMN_GAP,
                    panel_rect.y,
                    body.w - panel_w - COLUMN_GAP,
                    body.bottom() - panel_rect.y,
                );
                draw_side_card(grid, rect, card);
            }
        } else {
            let remaining = body.bottom().saturating_sub(left_y);
            if remaining >= 4 {
                let rect = Rect::new(body.x, left_y, body.w, remaining);
                draw_side_card(grid, rect, card);
            }
        }
    }
}

/// Draws one launch-splash frame: checkered stripes, animated wordmark,
/// tagline, five-light strip and the skip hint.
pub fn draw_splash(grid: &mut Grid, frame: u32) {
    let cols = grid.cols();
    let rows = grid.rows();
    if cols == 0 || rows == 0 {
        return;
    }
    let last_frame = SPLASH_FRAMES.saturating_sub(1).max(1);
    let progress = frame.min(last_frame) as usize;
    let shift = progress / 2;

    // Checkered stripes top and bottom (two rows each).
    if rows >= 8 {
        for band in [0usize, 2usize] {
            for r in 0..2 {
                let row = if band == 0 { r } else { rows - 2 + r };
                for col in 0..cols {
                    let light = (col + r + shift).is_multiple_of(2);
                    let ink = if light { INK_VALUE } else { INK_BORDER };
                    grid.put(col, row, '█', ink, false);
                }
            }
        }
    }

    // Big wordmark with a moving highlight sweep.
    let art_top = rows.saturating_sub(WORDMARK_ART.len() + 8) / 2 + 2;
    for (r, art) in WORDMARK_ART.iter().enumerate() {
        let width = art.chars().count();
        let x = cols.saturating_sub(width) / 2;
        for (c, ch) in art.chars().enumerate() {
            if ch == ' ' {
                continue;
            }
            let ink = if frame < 2 {
                INK_BORDER
            } else if (c + progress * 3 + r) % 11 < 3 {
                INK_SELECT_FG
            } else {
                INK_ACCENT
            };
            grid.put(x + c, art_top + r, ch, ink, true);
        }
    }

    // Tagline.
    let tag_row = art_top + WORDMARK_ART.len() + 1;
    let tag_x = cols.saturating_sub(TAGLINE.chars().count()) / 2;
    let tag_ink = if frame < 2 { INK_DIM } else { INK_LABEL };
    put_clipped(
        grid,
        tag_x,
        tag_row,
        cols.saturating_sub(tag_x),
        TAGLINE,
        tag_ink,
        true,
    );

    // Five start lights: light up one by one, then go out before the menu.
    let lights_row = tag_row + 2;
    if lights_row < rows {
        let lit = if frame + 2 >= SPLASH_FRAMES {
            0
        } else {
            (progress / 2 + 1).min(5)
        };
        let strip_width = 9usize;
        let start = cols.saturating_sub(strip_width) / 2;
        for index in 0..5 {
            let col = start + index * 2;
            if index < lit {
                grid.put(col, lights_row, '●', INK_BAD, true);
            } else {
                grid.put(col, lights_row, '○', INK_DIM, false);
            }
        }
    }

    // Skip hint just above the bottom stripe.
    if rows >= 4 {
        let hint_row = rows.saturating_sub(4);
        if hint_row > lights_row {
            let hint_x = cols.saturating_sub(SPLASH_SKIP_HINT.chars().count()) / 2;
            put_clipped(
                grid,
                hint_x,
                hint_row,
                cols.saturating_sub(hint_x),
                SPLASH_SKIP_HINT,
                INK_DIM,
                false,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        INK_SELECT_BG, INK_SELECT_FG, SelectionPage, SideCard, TAGLINE, TextLine, WORDMARK,
        WORDMARK_ART, begin, draw_selection, draw_splash, draw_wrapped, first_run_rect, is_wide,
        panel, selection_bar, showroom_rect, wrap_text,
    };
    use crate::textmode::{ColourMode, Grid, INK_DEFAULT};

    fn plain(ansi: &str) -> String {
        let mut out = String::new();
        let mut chars = ansi.chars();
        while let Some(ch) = chars.next() {
            if ch == '\x1b' {
                for next in chars.by_ref() {
                    if next == 'm' {
                        break;
                    }
                }
            } else if ch != '\r' && ch != '\n' {
                out.push(ch);
            }
        }
        out
    }

    #[test]
    fn layout_is_two_column_only_on_wide_and_tall_enough_terminals() {
        assert!(is_wide(120, 24));
        assert!(is_wide(108, 22));
        assert!(!is_wide(80, 24), "80x24 is the single-column narrow layout");
        assert!(!is_wide(107, 24));
        assert!(!is_wide(120, 21), "short terminals use the single column");
    }

    #[test]
    fn selection_bar_renders_red_background_in_both_colour_modes() {
        let mut grid = Grid::new(40, 5);
        selection_bar(&mut grid, 2, 1, 30, "Time Trial");
        let mut truecolor = String::new();
        grid.render(ColourMode::TrueColor, &mut truecolor);
        assert!(
            truecolor.contains(&format!(
                "\x1b[48;2;{};{};{}m",
                INK_SELECT_BG.r, INK_SELECT_BG.g, INK_SELECT_BG.b
            )),
            "24-bit red selection background missing: {truecolor:?}"
        );
        assert!(
            truecolor.contains(&format!(
                "\x1b[38;2;{};{};{}m",
                INK_SELECT_FG.r, INK_SELECT_FG.g, INK_SELECT_FG.b
            )),
            "white selection text missing"
        );
        let mut fallback = String::new();
        grid.render(ColourMode::Ansi256, &mut fallback);
        assert!(
            fallback.contains(&format!("\x1b[48;5;{}m", INK_SELECT_BG.c256)),
            "256-colour selection background missing: {fallback:?}"
        );
        assert!(
            !fallback.contains("\x1b[38;2;") && !fallback.contains("\x1b[48;2;"),
            "256-colour fallback must not emit 24-bit escapes"
        );
        let text = plain(&truecolor);
        assert!(
            text.contains("> Time Trial"),
            "selection bar text missing: {text:?}"
        );
    }

    #[test]
    fn header_shows_wordmark_tagline_driver_team_swatch_and_sound_status() {
        let profile = super::HeaderProfile {
            name: "Yash",
            team: "Asterion Motorsport",
            team_ink: INK_SELECT_BG,
            sound_on: true,
        };
        // Wide 120 columns keeps the full labelled header on one row.
        let mut grid = Grid::new(120, 24);
        let shell = begin(&mut grid, 120, 24, Some(&profile), "Press q to quit");
        let mut ansi = String::new();
        grid.render(ColourMode::TrueColor, &mut ansi);
        let text = plain(&ansi);
        let header = text.lines().next().unwrap_or_default();
        for needle in [
            WORDMARK,
            TAGLINE,
            "Player profile: Yash",
            "■ Asterion Motorsport",
            "Sound: On",
        ] {
            assert!(
                header.contains(needle),
                "wide header missing {needle:?}: {header}"
            );
        }
        assert!(
            shell.wide && shell.body.h == 22,
            "shell body: {:?}",
            shell.body
        );
        assert!(
            showroom_rect(&shell).is_some(),
            "wide menu exposes the right column rect"
        );

        // Narrow 80 columns keeps everything on the first row without the label.
        let mut narrow = Grid::new(80, 24);
        let narrow_shell = begin(&mut narrow, 80, 24, Some(&profile), "Press q to quit");
        let mut ansi = String::new();
        narrow.render(ColourMode::Ansi256, &mut ansi);
        let text = plain(&ansi);
        let header = text.lines().next().unwrap_or_default();
        for needle in [
            WORDMARK,
            TAGLINE,
            "Yash",
            "■ Asterion Motorsport",
            "Sound: On",
        ] {
            assert!(
                header.contains(needle),
                "narrow header missing {needle:?}: {header}"
            );
        }
        assert!(!narrow_shell.wide);
        assert!(
            showroom_rect(&narrow_shell).is_none(),
            "narrow layout has no right column"
        );
        assert_eq!(narrow_shell.body.w, 78);
    }

    #[test]
    fn narrow_selection_page_keeps_all_essential_text_within_80x24() {
        let profile = super::HeaderProfile {
            name: "Yash",
            team: "Asterion Motorsport",
            team_ink: INK_SELECT_BG,
            sound_on: true,
        };
        let page = SelectionPage {
            title: "130R - Quick Race - Setup".to_string(),
            panel_title: "OPTIONS",
            note: None,
            context: vec![TextLine::new("Circuit: Monza")],
            items: vec![
                super::MenuItem::new("Circuit           Monza"),
                super::MenuItem::new(
                    "Starting Compound Medium    balanced grip and wear (default)",
                ),
            ],
            selected: 1,
            description: vec![TextLine::new("Balanced grip and wear for a dry start.")],
            notes: vec![TextLine::new(
                "Every essential line wraps instead of being cut.",
            )],
            message: None,
            card: Some(SideCard::new(
                "COMPOUND · MEDIUM",
                vec![TextLine::new("Balanced grip and wear (default)")],
            )),
            hints: "Up/Down move   Left/Right change   Enter start race   Esc back".to_string(),
            narrow_hints: None,
        };
        let mut grid = Grid::new(80, 24);
        draw_selection(&mut grid, 80, 24, Some(&profile), &page);
        let mut ansi = String::new();
        grid.render(ColourMode::Ansi256, &mut ansi);
        let text = plain(&ansi);
        for needle in [
            "Terminal Formula Racing",
            "130R - Quick Race - Setup",
            "Circuit: Monza",
            "> Starting Compound Medium    balanced grip and wear (default)",
            "Balanced grip and wear for a dry start.",
            "Every essential line wraps instead of being cut.",
            "COMPOUND · MEDIUM",
            "Enter start race   Esc back",
        ] {
            assert!(
                text.contains(needle),
                "narrow page missing {needle:?}:\n{text}"
            );
        }
    }

    #[test]
    fn word_wrap_splits_on_spaces_and_hard_splits_long_words() {
        let wrapped = wrap_text("one two three four", 7);
        assert_eq!(wrapped, vec!["one two", "three", "four"]);
        let split = wrap_text("abcdefghij", 4);
        assert_eq!(split, vec!["abcd", "efgh", "ij"]);
        let empty = wrap_text("", 5);
        assert_eq!(empty, vec![String::new()]);
    }

    #[test]
    fn splash_frames_animate_and_carry_the_branding() {
        let mut first = Grid::new(80, 24);
        draw_splash(&mut first, 0);
        let mut ansi_first = String::new();
        first.render(ColourMode::Ansi256, &mut ansi_first);
        let text_first = plain(&ansi_first);
        for needle in [TAGLINE, WORDMARK_ART[0].trim(), super::SPLASH_SKIP_HINT] {
            assert!(
                text_first.contains(needle),
                "splash frame missing {needle:?}:\n{text_first}"
            );
        }
        assert!(text_first.contains('○') || text_first.contains('●'));
        let mut later = Grid::new(80, 24);
        draw_splash(&mut later, 6);
        let mut ansi_later = String::new();
        later.render(ColourMode::Ansi256, &mut ansi_later);
        assert_ne!(ansi_first, ansi_later, "splash frames must animate");
    }

    #[test]
    fn panel_clears_its_interior_and_keeps_content_inside_the_border() {
        let mut grid = Grid::new(30, 10);
        for col in 0..30 {
            grid.put(col, 2, '#', INK_DEFAULT, false);
        }
        let inner = panel(&mut grid, super::Rect::new(2, 2, 16, 5), "TITLE");
        assert_eq!(inner, super::Rect::new(3, 3, 14, 3));
        let mut ansi = String::new();
        grid.render(ColourMode::TrueColor, &mut ansi);
        let text = plain(&ansi);
        assert!(text.contains("╭─ TITLE"), "panel title missing:\n{text}");
        let inside: String = text
            .lines()
            .nth(3)
            .unwrap_or_default()
            .chars()
            .skip(3)
            .take(14)
            .collect();
        assert!(
            inside.trim().is_empty(),
            "panel interior should be cleared: {inside:?}"
        );
    }

    #[test]
    fn first_run_and_main_menu_reserve_the_right_column_for_the_showroom() {
        let profile = super::HeaderProfile {
            name: "Yash",
            team: "Asterion Motorsport",
            team_ink: INK_SELECT_BG,
            sound_on: true,
        };
        // 120x30 main menu: right column starts after the 48-column menu + 2 gap.
        let mut grid = Grid::new(120, 30);
        let shell = begin(&mut grid, 120, 30, Some(&profile), "Press q to quit");
        assert_eq!(shell.body, super::Rect::new(1, 2, 118, 26));
        assert_eq!(showroom_rect(&shell), Some(super::Rect::new(51, 2, 68, 26)));

        // 120x30 first run (no profile yet): after the 62-column welcome panel.
        let mut grid = Grid::new(120, 30);
        let shell = begin(&mut grid, 120, 30, None, "Enter save   Ctrl-C quit");
        assert_eq!(
            first_run_rect(&shell),
            Some(super::Rect::new(65, 2, 54, 26))
        );

        // Minimum wide layout 108x22 keeps a usable right column on both screens.
        let mut grid = Grid::new(108, 22);
        let shell = begin(&mut grid, 108, 22, Some(&profile), "Press q to quit");
        assert_eq!(shell.body, super::Rect::new(1, 1, 106, 20));
        assert_eq!(showroom_rect(&shell), Some(super::Rect::new(51, 1, 56, 20)));
        let mut grid = Grid::new(108, 22);
        let shell = begin(&mut grid, 108, 22, None, "Enter save   Ctrl-C quit");
        assert_eq!(
            first_run_rect(&shell),
            Some(super::Rect::new(65, 1, 42, 20))
        );

        // Narrow layouts have no right column for either screen.
        let mut grid = Grid::new(80, 24);
        let shell = begin(&mut grid, 80, 24, Some(&profile), "Press q to quit");
        assert_eq!(showroom_rect(&shell), None);
        assert_eq!(first_run_rect(&shell), None);
        let mut grid = Grid::new(120, 21);
        let shell = begin(&mut grid, 120, 21, None, "Enter save   Ctrl-C quit");
        assert_eq!(first_run_rect(&shell), None);
    }

    #[test]
    fn wrapped_lines_stop_at_the_bottom_of_their_area() {
        let mut grid = Grid::new(20, 4);
        let lines = vec![TextLine::new("aa bb cc dd ee ff gg hh")];
        let next = draw_wrapped(&mut grid, 0, 1, 6, 3, &lines);
        assert_eq!(next, 3);
        let mut ansi = String::new();
        grid.render(ColourMode::TrueColor, &mut ansi);
        let text = plain(&ansi);
        assert!(text.contains("aa bb"), "{text}");
        assert!(text.contains("cc dd"), "{text}");
        assert!(
            !text.contains("ee ff"),
            "rows past the bottom must not draw: {text}"
        );
    }
}
