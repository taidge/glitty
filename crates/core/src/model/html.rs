//! Clipboard HTML for a frozen terminal. Only the terminal's displayed glyphs
//! and fixed CSS declarations are exported. OSC strings never become markup.
use crate::{
    Buffer, frame,
    history::Entry,
    selection::{Kind, Range},
};
use alacritty_terminal::{
    term::{
        cell::{Cell, Flags},
        color::Colors,
    },
    vte::ansi::{NamedColor, Rgb},
};
use std::{
    fmt::{self, Write},
    sync::Arc,
};

const HTML_LIMIT: usize = 8 * 1024 * 1024;
const TOO_LARGE: &str = "Terminal HTML exceeds 8 MiB";
const NO_OUTPUT: &str = "This command has no available output in the terminal snapshot";

pub(super) struct HtmlFont {
    families: Arc<[String]>,
    normal: u16,
    bold: u16,
}

/// Effective logical pixels for clipboard CSS. An omitted line height leaves
/// line spacing up to the destination, as in the original font-only API.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HtmlMetrics {
    pub font: f64,
    pub line_height: Option<f64>,
    pub letter_spacing: f64,
}

impl Default for HtmlMetrics {
    fn default() -> Self {
        Self {
            font: 14.,
            line_height: None,
            letter_spacing: 0.,
        }
    }
}

impl Buffer {
    /// Bind the workbench's font choices to this snapshot. Screen changes
    /// after the selection starts must not alter subsequent clipboard copies.
    pub fn set_html_font(&mut self, families: Arc<[String]>, normal: u16, bold: u16) {
        let valid = |weight: u16| (1..=1000).contains(&weight);
        let normal = if valid(normal) { normal } else { 400 };
        let bold = if valid(bold) { bold } else { 700 };
        self.html_font = if families.is_empty() && normal == 400 && bold == 700 {
            None
        } else {
            Some(HtmlFont {
                families,
                normal,
                bold,
            })
        };
    }

    pub fn selection_html(&self, range: Range) -> Result<String, String> {
        self.selection_html_with_metrics(range, HtmlMetrics::default())
    }

    pub fn selection_html_with_font(&self, range: Range, font: f64) -> Result<String, String> {
        self.selection_html_with_metrics(
            range,
            HtmlMetrics {
                font,
                ..Default::default()
            },
        )
    }

    pub fn selection_html_with_metrics(
        &self,
        range: Range,
        metrics: HtmlMetrics,
    ) -> Result<String, String> {
        self.render_html(range, None, metrics)
    }

    pub fn command_output_html(&mut self, entry: &Entry) -> Result<String, String> {
        self.command_output_html_with_metrics(entry, HtmlMetrics::default())
    }

    pub fn command_output_html_with_font(
        &mut self,
        entry: &Entry,
        font: f64,
    ) -> Result<String, String> {
        self.command_output_html_with_metrics(
            entry,
            HtmlMetrics {
                font,
                ..Default::default()
            },
        )
    }

    pub fn command_output_html_with_metrics(
        &mut self,
        entry: &Entry,
        metrics: HtmlMetrics,
    ) -> Result<String, String> {
        // Validate the entry against this snapshot and use the exact bounded
        // plaintext as a stop condition, even if it ends inside a long row.
        let text = self.command_output(entry);
        let hit = entry.output.filter(|_| !text.is_empty()).ok_or(NO_OUTPUT)?;
        let range = Range {
            kind: Kind::Simple,
            start: hit.start,
            end: hit.end,
        };
        self.render_html(range, Some(&text), metrics)
    }

    fn render_html(
        &self,
        range: Range,
        mut expected: Option<&str>,
        metrics: HtmlMetrics,
    ) -> Result<String, String> {
        // A selection owns a copy of the palette at capture time. Theme
        // changes and screen-only contrast adjustments cannot alter the copy.
        let colors = self.palette.export(self.colors);
        let mut html =
            Html::new(&colors, metrics, self.html_font.as_ref()).map_err(|_| TOO_LARGE)?;
        let mut result = Ok(());
        let mut any = false;
        self.visit_selection(range, |cell, c| {
            if let Some(rest) = expected {
                if rest.is_empty() {
                    return false;
                }
                if let Some(tail) = rest.strip_prefix(c) {
                    expected = Some(tail);
                } else if c == ' ' && rest.starts_with('\n') {
                    // Command output trims spaces immediately before a hard break.
                    return true;
                } else {
                    return false;
                }
            }
            any = true;
            result = html.glyph(cell, c, &colors);
            result.is_ok()
        });
        result.map_err(|_| TOO_LARGE)?;
        if expected.is_some_and(|s| !s.is_empty()) {
            return Err(NO_OUTPUT.into());
        }
        if !any {
            return Err("The terminal selection is empty".into());
        }
        html.finish().map_err(|_| TOO_LARGE.into())
    }
}

// Keeping the size check in the writer also accounts for escaped characters,
// every style change, and the final closing tags. Never return partial HTML.
struct Html {
    text: String,
    style: Option<Style>,
    bold: u16,
}

impl Write for Html {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if s.len() > HTML_LIMIT - self.text.len() {
            return Err(fmt::Error);
        }
        self.text.push_str(s);
        Ok(())
    }
}

struct Hex(Rgb);

impl fmt::Display for Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.0.r, self.0.g, self.0.b)
    }
}

impl Html {
    fn new(
        colors: &Colors,
        metrics: HtmlMetrics,
        face: Option<&HtmlFont>,
    ) -> Result<Self, fmt::Error> {
        let font = if metrics.font.is_finite() {
            metrics.font.clamp(6., 100.)
        } else {
            14.
        };
        let fg = colors[NamedColor::Foreground].unwrap_or(frame::FOREGROUND);
        let bg = colors[NamedColor::Background].unwrap_or(frame::BACKGROUND);
        // Wrap the text in a span so HTML parsing preserves a leading LF.
        let mut html = Self {
            text: String::with_capacity(1024),
            style: None,
            bold: face.map_or(700, |f| f.bold),
        };
        write!(
            html,
            "<html><body><!--StartFragment--><pre style=\"color: {}; background-color: {}; \
             font-family: ",
            Hex(fg),
            Hex(bg),
        )?;
        html.families(face.map(|f| f.families.as_ref()).unwrap_or_default())?;
        write!(html, "; font-size: {font}px;")?;
        if let Some(face) = face
            && face.normal != 400
        {
            write!(html, " font-weight: {};", face.normal)?;
        }
        if let Some(height) = metrics.line_height.filter(|h| h.is_finite() && *h > 0.) {
            // Largest supported zoom: 100px font, 143px base row, 10x height.
            let height = height.clamp(font.ceil(), 1430.);
            write!(html, " line-height: {height}px;")?;
        }
        if metrics.letter_spacing.is_finite() && metrics.letter_spacing != 0. {
            let spacing = metrics.letter_spacing.clamp(-100., 100.);
            write!(html, " letter-spacing: {spacing}px;")?;
        }
        html.write_str("\"><span>")?;
        Ok(html)
    }

    fn families(&mut self, names: &[String]) -> fmt::Result {
        let mut any = false;
        for name in names {
            if name.trim().is_empty() || name.chars().any(char::is_control) {
                continue;
            }
            if any {
                self.write_str(", ")?;
            }
            any = true;
            match name.as_str() {
                "monospace" | "serif" | "sans-serif" | "system-ui" | "cursive" | "fantasy" => {
                    self.write_str(name)?;
                }
                _ => {
                    // One CSS string inside a double-quoted HTML attribute.
                    // Escaping punctuation as CSS code points protects both
                    // parsers, even after the HTML parser decodes entities.
                    self.write_char('\'')?;
                    for c in name.chars() {
                        if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') {
                            self.write_char(c)?;
                        } else {
                            write!(self, "\\{:x} ", c as u32)?;
                        }
                    }
                    self.write_char('\'')?;
                }
            }
        }
        if !any {
            self.write_str("Consolas, monospace")?;
        }
        Ok(())
    }

    fn glyph(&mut self, cell: Option<&Cell>, c: char, colors: &Colors) -> fmt::Result {
        let style = cell.and_then(|c| Style::for_cell(c, colors));
        if self.style != style {
            if self.style.is_some() {
                self.write_str("</span>")?;
            }
            if let Some(next) = style {
                next.open(self)?;
            }
            self.style = style;
        }
        match c {
            '<' => self.write_str("&lt;"),
            '>' => self.write_str("&gt;"),
            '&' => self.write_str("&amp;"),
            '"' => self.write_str("&quot;"),
            '\'' => self.write_str("&#39;"),
            _ => self.write_char(c),
        }
    }

    fn finish(mut self) -> Result<String, fmt::Error> {
        if self.style.is_some() {
            self.write_str("</span>")?;
        }
        self.write_str("</span></pre><!--EndFragment--></body></html>")?;
        Ok(self.text)
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: Option<Rgb>,
    bg: Option<Rgb>,
    underline: Option<Rgb>,
    flags: Flags,
}

impl Style {
    fn for_cell(cell: &Cell, colors: &Colors) -> Option<Self> {
        let (mut fg, mut bg) = frame::cell_colors(cell, colors);
        // Ordinary defaults are already on the pre element.
        if !cell.flags.contains(Flags::INVERSE) {
            use alacritty_terminal::vte::ansi::Color;
            if cell.fg == Color::Named(NamedColor::Foreground) && !cell.flags.contains(Flags::DIM) {
                fg = None;
            }
            if cell.bg == Color::Named(NamedColor::Background) {
                bg = None;
            }
        }
        let mut flags =
            cell.flags & (Flags::BOLD | Flags::ITALIC | Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
        if cell.flags.contains(Flags::HIDDEN) {
            // The shared glyph iterator has already masked the characters.
            flags = Flags::empty();
            fg = None;
        }
        if flags.is_empty() && fg.is_none() && bg.is_none() {
            return None;
        }
        let underline = if flags.intersects(Flags::ALL_UNDERLINES) {
            cell.underline_color()
                .and_then(|c| frame::resolve(c, colors))
        } else {
            None
        };
        Some(Self {
            fg,
            bg,
            underline,
            flags,
        })
    }

    fn open(self, html: &mut Html) -> fmt::Result {
        html.write_str("<span style=\"")?;
        if let Some(fg) = self.fg {
            write!(html, "color: {};", Hex(fg))?;
        }
        if let Some(bg) = self.bg {
            write!(html, "background-color: {};", Hex(bg))?;
        }
        if self.flags.contains(Flags::BOLD) {
            let bold = html.bold;
            if bold == 700 {
                html.write_str("font-weight: bold;")?;
            } else {
                write!(html, "font-weight: {bold};")?;
            }
        }
        if self.flags.contains(Flags::ITALIC) {
            html.write_str("font-style: italic;")?;
        }
        if self
            .flags
            .intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
        {
            html.write_str("text-decoration:")?;
            if self.flags.intersects(Flags::ALL_UNDERLINES) {
                html.write_str(" underline")?;
                for (flag, style) in [
                    (Flags::DOUBLE_UNDERLINE, " double"),
                    (Flags::UNDERCURL, " wavy"),
                    (Flags::DOTTED_UNDERLINE, " dotted"),
                    (Flags::DASHED_UNDERLINE, " dashed"),
                ] {
                    if self.flags.contains(flag) {
                        html.write_str(style)?;
                        break;
                    }
                }
            }
            if self.flags.contains(Flags::STRIKEOUT) {
                html.write_str(" line-through")?;
            }
            html.write_char(';')?;
        }
        if let Some(color) = self.underline {
            write!(html, "text-decoration-color: {};", Hex(color))?;
        }
        html.write_str("\">")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        index::{Column, Line},
        vte::ansi::Color,
    };

    fn text(cols: u16, content: &str) -> Buffer {
        Buffer::from_ansi(2, cols, 40, content.as_bytes(), 100, 1)
    }

    fn simple(first: usize, last: usize) -> Range {
        Range {
            kind: Kind::Simple,
            start: (100, first),
            end: (100, last),
        }
    }

    // Compare the contents of the HTML spans with the plaintext clipboard.
    fn contents(html: &str) -> String {
        let mut result = String::new();
        let mut tag = false;
        for c in html.chars() {
            match c {
                '<' => tag = true,
                '>' => tag = false,
                _ if !tag => result.push(c),
                _ => {}
            }
        }
        result
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&amp;", "&")
    }

    #[test]
    fn copied_font_is_frozen_and_sgr_bold_can_use_a_lighter_face() {
        let mut b = text(24, "one\x1b[1mtwo\x1b[0mthree");
        let range = simple(0, 11);
        let baseline = b.selection_html(range).unwrap();
        let mut families: Arc<[String]> =
            vec!["Cascadia Mono".into(), "等宽".into(), "monospace".into()].into();
        b.set_html_font(families.clone(), 700, 400);
        Arc::make_mut(&mut families)[0] = "Changed".into();
        let html = b.selection_html_with_font(range, 16.).unwrap();
        assert!(html.contains(
            "font-family: 'Cascadia Mono', '等宽', monospace; font-size: 16px; font-weight: 700;"
        ));
        assert!(html.contains("one<span style=\"font-weight: 400;\">two</span>three"));
        assert_eq!(contents(&html), "onetwothree");
        b.set_html_font(Arc::default(), 350, 875);
        let custom = b.selection_html(range).unwrap();
        assert!(
            custom.contains("font-family: Consolas, monospace; font-size: 14px; font-weight: 350;")
        );
        assert!(custom.contains("font-weight: 875;"));
        b.set_html_font(Arc::default(), 0, 1001);
        assert_eq!(b.selection_html(range).unwrap(), baseline);
        b.set_html_font(Arc::default(), 400, 700);
        assert_eq!(b.selection_html(range).unwrap(), baseline);
    }

    #[test]
    fn css_family_names_cannot_escape_the_string_or_html_attribute() {
        let mut b = text(12, "<x>");
        let hostile = r#"A'";background:url(foo)"><img src=x>&quot;\ "#;
        b.set_html_font(
            vec![
                "x\0y".into(),
                "no\nline".into(),
                hostile.into(),
                "A,B".into(),
                "serif".into(),
                "monospace".into(),
            ]
            .into(),
            400,
            700,
        );
        let html = b.selection_html(simple(0, 3)).unwrap();
        assert!(html.contains(r#"'A\27 \22 \3b background\3a url\28 foo\29 \22 \3e \3c img src\3d x\3e \26 quot\3b \5c  '"#));
        assert!(html.contains(r#"'A\2c B', serif, monospace;"#));
        for bad in ["<img", "background:", "url(", "&quot;", "\0", "\n"] {
            assert!(!html.contains(bad));
        }
        assert_eq!(contents(&html), "<x>");
    }

    #[test]
    fn default_and_font_only_clipboard_fragments_keep_the_original_markup() {
        let b = text(12, "ab");
        let r = simple(0, 2);
        let original = concat!(
            "<html><body><!--StartFragment--><pre style=\"color: #d4dcea; background-color: #13161b; ",
            "font-family: Consolas, monospace; font-size: 14px;\"><span>ab",
            "</span></pre><!--EndFragment--></body></html>"
        );
        assert_eq!(b.selection_html(r).unwrap(), original);
        assert_eq!(
            b.selection_html_with_metrics(r, HtmlMetrics::default())
                .unwrap(),
            original
        );
        assert_eq!(
            b.selection_html_with_font(r, 17.5).unwrap(),
            original.replace("14px", "17.5px")
        );
    }

    #[test]
    fn selection_exports_pixel_spacing_without_affecting_escape_or_ansi_styles() {
        let b = text(32, "\x1b[1m<&>界e\u{301}");
        let metrics = HtmlMetrics {
            font: 17.5,
            line_height: Some(31.),
            letter_spacing: -2.,
        };
        let r = simple(0, 6);
        let html = b.selection_html_with_metrics(r, metrics).unwrap();
        assert!(
            html.contains("font-size: 17.5px; line-height: 31px; letter-spacing: -2px;\"><span>")
        );
        assert_eq!(html.matches("letter-spacing:").count(), 1);
        assert!(html.contains("font-weight: bold;"));
        assert!(html.contains("&lt;&amp;&gt;界e\u{301}"));
        assert_eq!(contents(&html), b.selection_text(r));
    }

    #[test]
    fn unsafe_css_numbers_are_never_exported() {
        let b = text(12, "x");
        let r = simple(0, 1);
        for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let metrics = HtmlMetrics {
                font: invalid,
                line_height: Some(invalid),
                letter_spacing: invalid,
            };
            assert_eq!(
                b.selection_html_with_metrics(r, metrics),
                b.selection_html(r)
            );
        }
        let clipped = HtmlMetrics {
            font: f64::MAX,
            line_height: Some(f64::MAX),
            letter_spacing: -f64::MAX,
        };
        let html = b.selection_html_with_metrics(r, clipped).unwrap();
        assert!(html.contains("font-size: 100px; line-height: 1430px; letter-spacing: -100px;"));
        let tiny = HtmlMetrics {
            font: 17.5,
            line_height: Some(1.),
            letter_spacing: -0.,
        };
        let html = b.selection_html_with_metrics(r, tiny).unwrap();
        assert!(html.contains("font-size: 17.5px; line-height: 18px;\"><span>"));
        let only_spacing = HtmlMetrics {
            font: 14.,
            line_height: Some(-1.),
            letter_spacing: 2.,
        };
        let html = b.selection_html_with_metrics(r, only_spacing).unwrap();
        assert!(html.contains("font-size: 14px; letter-spacing: 2px;\"><span>"));
    }

    #[test]
    fn markup_is_escaped_and_osc_hyperlinks_are_never_exported() {
        let b = text(
            64,
            concat!(
                "\x1b]8;;https://example.invalid/\x1b\\",
                "<&>'\"\x1b]8;;\x1b\\<!--EndFragment-->\x1b[1;3;38;2;18;52;86mA<&\x1b[0m"
            ),
        );
        let r = simple(0, 64);
        let html = b.selection_html(r).unwrap();
        assert!(html.starts_with("<html><body><!--StartFragment--><pre"));
        assert!(html.ends_with("<!--EndFragment--></body></html>"));
        assert_eq!(html.matches("<!--EndFragment-->").count(), 1);
        assert!(html.contains("font-family: Consolas, monospace; font-size: 14px;"));
        assert!(html.contains("&lt;&amp;&gt;&#39;&quot;"));
        assert!(html.contains("color: #123456;"));
        assert!(html.contains("font-weight: bold;"));
        assert!(html.contains("font-style: italic;"));
        assert!(html.contains("A&lt;&amp;"));
        assert!(!html.contains("example.invalid"));
        assert_eq!(contents(&html), b.selection_text(r));
    }

    #[test]
    fn ansi_overrides_inverse_dim_and_underline_match_grid_colors() {
        let mut b = text(12, "abcd");
        b.colors[1usize] = Some(Rgb { r: 1, g: 2, b: 3 });
        let line = &mut b.grid[Line(0)];
        line[Column(0)].fg = Color::Named(NamedColor::Red);
        line[Column(1)].fg = Color::Indexed(1);
        line[Column(2)].flags = Flags::INVERSE | Flags::DIM;
        line[Column(2)].fg = Color::Spec(Rgb { r: 9, g: 12, b: 15 });
        line[Column(2)].bg = Color::Indexed(196);
        line[Column(3)].flags = Flags::UNDERCURL | Flags::STRIKEOUT;
        line[Column(3)].set_underline_color(Some(Color::Indexed(1)));
        let html = b.selection_html(simple(0, 4)).unwrap();
        assert!(html.contains("color: #010203;\">ab</span>"));
        assert!(html.contains("color: #ff0000;background-color: #06080a;"));
        assert!(html.contains("text-decoration: underline wavy line-through;"));
        assert!(html.contains("text-decoration-color: #010203;"));
        assert_eq!(contents(&html), "abcd");
    }

    #[test]
    fn clipboard_shares_selection_edges_trimming_and_line_breaks() {
        let b = text(5, "abcd界e\u{301}x\r\nz\x1b[8m私\u{308}\x1b[28mX\r\nABCD");
        let top = b.top();
        let all = b.select_all_range();
        for r in [
            all,
            Range {
                kind: Kind::Block,
                start: (101, 1),
                end: (103, 4),
            },
            Range {
                kind: Kind::Lines,
                start: (100, 0),
                end: (101, 5),
            },
        ] {
            let html = b.selection_html(r).unwrap();
            assert_eq!(contents(&html), b.selection_text(r));
            assert!(!html.contains('私') && !html.contains('\u{308}'));
        }
        assert_eq!(
            contents(&b.selection_html(all).unwrap()),
            "abcd界e\u{301}x\nz  X\nABCD"
        );
        assert_eq!(b.top(), top);
        assert!(b.selection_html(simple(5, 5)).is_err());
        assert!(b.selection_html(simple(0, usize::MAX)).is_err());
    }

    #[test]
    fn output_must_match_the_frozen_command_and_ends_before_the_next_prompt() {
        let mut b = text(
            48,
            concat!(
                "\x1b]633;A\x07PS> \x1b]633;B\x07show\x1b]633;C\x07\r\n",
                "\x1b[31m<ok>&\x1b[0m\x1b[8msecret\x1b[28m\r\n",
                "done\x1b]633;D;0\x07\x1b]633;A\x07PS> \x1b]633;B\x07"
            ),
        );
        let mut entry = b.recent_commands().remove(0);
        let html = b.command_output_html(&entry).unwrap();
        assert!(html.contains("color: #ee7884;"));
        assert!(html.contains("&lt;ok&gt;&amp;"));
        assert_eq!(contents(&html), "<ok>&\ndone");
        assert_eq!(contents(&html), b.command_output(&entry));
        assert_eq!(b.command_output_html_with_font(&entry, 14.).unwrap(), html);
        let metrics = HtmlMetrics {
            font: 16.,
            line_height: Some(27.),
            letter_spacing: 3.,
        };
        let spaced = b.command_output_html_with_metrics(&entry, metrics).unwrap();
        assert_eq!(
            spaced,
            html.replace(
                "font-size: 14px;",
                "font-size: 16px; line-height: 27px; letter-spacing: 3px;"
            )
        );
        b.set_html_font(vec!["Mono".into(), "monospace".into()].into(), 550, 900);
        let with_font = b.command_output_html_with_metrics(&entry, metrics).unwrap();
        assert!(with_font.contains(
            "font-family: 'Mono', monospace; font-size: 16px; font-weight: 550; line-height: 27px;"
        ));
        assert_eq!(contents(&with_font), b.command_output(&entry));
        entry.output.as_mut().unwrap().end.1 += 1;
        assert!(b.command_output_html(&entry).is_err());
        assert!(b.command_output_html_with_metrics(&entry, metrics).is_err());
        entry.output.as_mut().unwrap().end.1 -= 1;
        entry.command = "other".into();
        assert!(b.command_output_html(&entry).is_err());
    }

    #[test]
    fn output_limit_stops_html_at_the_last_complete_plaintext_glyph() {
        let mut b = text(
            80,
            &format!(
                "\x1b]133;B\x07test\x1b]133;C\x07\r\n{}\x1b]133;D;0\x07",
                "x".repeat(70)
            ),
        );
        let mut cluster = Cell {
            c: 'x',
            ..Cell::default()
        };
        for _ in 0..8192 {
            cluster.push_zerowidth('\u{301}');
        }
        for col in 0..70 {
            b.grid[Line(1)][Column(col)] = cluster.clone();
        }
        let entry = b.recent_commands().remove(0);
        let plain = b.command_output(&entry);
        assert_eq!(plain.len(), 63 * 16385);
        let html = b.command_output_html(&entry).unwrap();
        assert_eq!(contents(&html), plain);
    }

    #[test]
    fn size_limit_counts_escaping_and_closing_tags() {
        let mut html = Html::new(&Colors::default(), HtmlMetrics::default(), None).unwrap();
        html.text = "x".repeat(HTML_LIMIT - 4);
        assert!(html.families(&["<".into()]).is_err());
        assert!(html.glyph(None, '&', &Colors::default()).is_err());
        assert!(html.finish().is_err());
    }
}
