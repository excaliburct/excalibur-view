//! Changing the words already on a sheet.
//!
//! Click text on a drawing and the paragraph it is in opens for typing, right
//! where it is. Change the words, the size, the font, the colour or how it
//! lines up, and it is written back into the page: the old text taken out, the
//! new text set in the same place and wrapped to the same width.
//!
//! What a page calls text is a scatter of pieces — a word, a line, sometimes a
//! single letter each — with nothing that says which belong together. So the
//! pieces are put back together the way a reader would: pieces on one
//! baseline and close enough are one line, and lines of one size, stacked at
//! one spacing and lined up with each other, are one paragraph. All of it is
//! done along the text's own direction, so a note turned sideways on a
//! rotated sheet is read and written the same as one that isn't.
//!
//! A file's own font is kept when it can set every letter typed. A font that
//! was cut down to the letters the drawing used can only set those again; a
//! new letter means the paragraph is set in a standard font instead, and the
//! window says so before anything is written.
//!
//! Nothing is written unless the rest of the sheet is exactly as it was: the
//! sheet is drawn before and after with the paragraph left out of both, and
//! if they differ anywhere the change is thrown away and the drawing left
//! alone. Undo takes the text back to what it was.

/// One piece of text on a page, as the page has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    /// Which object on the page, in the page's own order.
    pub object: usize,
    pub text: String,
    /// Where its baseline starts, in PDF space.
    pub origin: [f64; 2],
    /// The way the text runs, as a unit vector in PDF space.
    pub along: [f64; 2],
    /// The height of its letters, in points.
    pub size: f64,
    /// How far it runs along its baseline, in points.
    pub advance: f64,
    pub colour: [u8; 3],
    /// Which font, as the page names it, and what it looks like.
    pub font: String,
    pub bold: bool,
    pub italic: bool,
    /// Inside a Form `XObject`: a flattened stamp or markup, or a sheet drawn
    /// as one form. Shown, never changed in place. // WHAT: whether the piece is in a form. WHY: a form can be shared by every sheet in the set, so changing it here would change them all
    pub held: bool,
}

/// How a paragraph's lines line up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Left,
    Centre,
    Right,
}

impl Align {
    pub const ALL: &'static [Align] = &[Align::Left, Align::Centre, Align::Right];

    pub fn name(self) -> &'static str {
        match self {
            Align::Left => "Left",
            Align::Centre => "Centre",
            Align::Right => "Right",
        }
    }
}

/// The font to set new words in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Family {
    /// The one the paragraph already has, when it can set every letter.
    #[default]
    Keep,
    Sans,
    Serif,
    Mono,
}

impl Family {
    pub const ALL: &'static [Family] = &[Family::Keep, Family::Sans, Family::Serif, Family::Mono];

    pub fn name(self) -> &'static str {
        match self {
            Family::Keep => "Its own font",
            Family::Sans => "Helvetica",
            Family::Serif => "Times",
            Family::Mono => "Courier",
        }
    }

    /// The standard font of this family, as PDF names it.
    pub fn standard(self, bold: bool, italic: bool) -> &'static str {
        match (self, bold, italic) {
            (Family::Serif, false, false) => "Times-Roman",
            (Family::Serif, true, false) => "Times-Bold",
            (Family::Serif, false, true) => "Times-Italic",
            (Family::Serif, true, true) => "Times-BoldItalic",
            (Family::Mono, false, false) => "Courier",
            (Family::Mono, true, false) => "Courier-Bold",
            (Family::Mono, false, true) => "Courier-Oblique",
            (Family::Mono, true, true) => "Courier-BoldOblique",
            (_, false, false) => "Helvetica",
            (_, true, false) => "Helvetica-Bold",
            (_, false, true) => "Helvetica-Oblique",
            (_, true, true) => "Helvetica-BoldOblique",
        }
    }

    /// The standard family nearest a font the file names.
    pub fn nearest(font: &str) -> Family {
        let f = font.to_lowercase();
        if f.contains("courier") || f.contains("mono") || f.contains("consol") {
            Family::Mono
        } else if f.contains("times") || f.contains("serif") && !f.contains("sans") || f.contains("roman") || f.contains("georgia") || f.contains("garamond") {
            Family::Serif
        } else {
            Family::Sans
        }
    }
}

/// A paragraph found on a page: which pieces it is made of, what it says,
/// and where and how it is set. Everything in PDF space unless it says.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// The pieces, in reading order: their words and where each starts. Used
    /// to find them again when the change is written, in case the page has
    /// been read again since.
    pub pieces: Vec<(String, [f64; 2])>,
    /// The objects they are, in the page's order.
    pub objects: Vec<usize>,
    /// Its lines as they are on the page.
    pub lines: Vec<String>,
    /// The way the text runs, and the way is up from it.
    pub along: [f64; 2],
    pub up: [f64; 2],
    /// In the text's own space: where the lines start, the baseline of the
    /// first, how wide the widest runs, the gap from one baseline to the next.
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub spacing: f64,
    pub size: f64,
    pub colour: [u8; 3],
    pub font: String,
    pub bold: bool,
    pub italic: bool,
    pub align: Align,
    /// Where each line starts and ends along the text, in the text's own space. // WHAT: each line's run. WHY: the editor fits its letters to the widest line so its words sit over the sheet's
    pub ends: Vec<[f64; 2]>,
    /// Some of its words are inside a Form `XObject`. // WHAT: held, as its pieces are. WHY: the tool outlines it but won't change it
    pub held: bool,
}

impl Found {
    /// What it says, with its lines run together the way a paragraph reads.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for line in &self.lines {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if out.ends_with('-') && line.chars().next().is_some_and(|c| c.is_lowercase()) {
                // A word broken over two lines comes back whole.
                out.pop();
            } else if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(line);
        }
        out
    }

    /// Its words as the sheet breaks them, a line each. // WHAT: the lines joined by line breaks. WHY: drawing notes are broken by hand, so the editor opens with the sheet's own lines and only a line that grows past the width wraps
    #[must_use]
    pub fn as_typed(&self) -> String {
        self.lines.iter().map(|l| l.trim()).collect::<Vec<_>>().join("\n") // WHAT: each line, trimmed, one to a row. WHY: the same
    }

    /// A point in the text's own space, in PDF space.
    pub fn to_page(&self, x: f64, y: f64) -> [f64; 2] {
        [x * self.along[0] + y * self.up[0], x * self.along[1] + y * self.up[1]]
    }

    /// The four corners of the paragraph, in PDF space: the tops of its first
    /// line's letters to the bottoms of its last's.
    pub fn corners(&self) -> [[f64; 2]; 4] {
        let top = self.top + self.size * 0.85;
        let bottom = self.top - self.spacing * (self.lines.len().max(1) - 1) as f64 - self.size * 0.3;
        [
            self.to_page(self.left, bottom),
            self.to_page(self.left + self.width, bottom),
            self.to_page(self.left + self.width, top),
            self.to_page(self.left, top),
        ]
    }

    /// Whether a point in PDF space is on it.
    pub fn holds(&self, p: [f64; 2]) -> bool {
        let x = p[0] * self.along[0] + p[1] * self.along[1];
        let y = p[0] * self.up[0] + p[1] * self.up[1];
        let top = self.top + self.size * 0.85;
        let bottom = self.top - self.spacing * (self.lines.len().max(1) - 1) as f64 - self.size * 0.3;
        let pad = self.size * 0.2;
        x >= self.left - pad && x <= self.left + self.width + pad && y >= bottom - pad && y <= top + pad
    }
}

/// Where the editor's words go on the screen, and in what size and spacing,
/// so that the words typed sit over the words on the sheet. // WHAT: the editor's placement. WHY: an editor in its own size and wrap, off to one side of the words, is what came up "all screwed up"
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    /// The top left of the words themselves, on the screen. // WHAT: the galley's origin. WHY: the frame round it is set back from here
    pub at: egui::Pos2,
    /// The letters' size, in screen points. // WHAT: the font size. WHY: the sheet's size at the zoom in view
    pub size: f32,
    /// One baseline to the next, in screen points, or the font's own. // WHAT: the line height. WHY: lines stack at the sheet's own spacing
    pub line_height: Option<f32>,
    /// Added after each letter, in screen points. // WHAT: letter spacing. WHY: fits the editor's font to the sheet's, line for line
    pub spacing: f32,
    /// How wide the words may run before they wrap, in screen points. // WHAT: the wrap width. WHY: the paragraph's own width
    pub width: f32,
    /// Over the words on the sheet, or beside them. // WHAT: where it is. WHY: words turned on the screen, or too small to read, are edited in a box beside them instead
    pub over: bool,
    /// The paragraph's box on the screen. // WHAT: its four corners. WHY: covered in white while the words are open over it
    pub cover: Vec<egui::Pos2>,
}

/// The margin round the editor's words, and the line round that, in screen points. // WHAT: the frame's insets. WHY: the frame is set back by both so the words stay where they are placed
pub const EDITOR_MARGIN: i8 = 2; // WHAT: the inner margin. WHY: a little room inside the outline
/// The outline's width. // WHAT: the stroke. WHY: part of the inset
pub const EDITOR_STROKE: f32 = 1.0; // WHAT: one point. WHY: thin enough not to hide neighbouring lines

/// The words laid out the way the editor shows them. // WHAT: one layout for the editor and its tests. WHY: what is tested is what is drawn
#[must_use]
pub fn job(text: &str, p: &Placement, colour: egui::Color32, wrap: f32) -> egui::text::LayoutJob {
    let format = egui::TextFormat { // WHAT: how the editor's letters are set. WHY: fitted to the sheet
        font_id: egui::FontId::proportional(p.size), // WHAT: the size. WHY: the sheet's, at this zoom
        color: colour, // WHAT: its colour. WHY: the paragraph's own
        extra_letter_spacing: p.spacing, // WHAT: the fitted spacing. WHY: line for line over the sheet's words
        line_height: p.line_height, // WHAT: the sheet's line spacing. WHY: line for line over the sheet's words
        ..Default::default()
    };
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), format); // WHAT: one run of words in one format. WHY: a paragraph is one format here
    job.wrap.max_width = wrap; // WHAT: where it wraps. WHY: the paragraph's width
    job.round_output_to_gui = false; // WHAT: letters left where the sums put them, not snapped to whole pixels. WHY: snapping moved a line's end in steps of several pixels, so no spacing could make it meet the sheet's
    job // WHAT: the job. WHY: laid out by the caller
}

/// A PDF size or coordinate as the screen's single-precision number. // WHAT: the one place an f64 is narrowed to an f32. WHY: the screen's maths is f32 and the sheet's is f64, and a page is far inside f32's range
#[must_use]
#[allow(clippy::cast_possible_truncation)] // WHAT: f64 cut to f32. WHY: no conversion without a cast exists for a float; the cast saturates and never misbehaves, and a sheet's numbers are small
pub fn narrow(value: f64) -> f32 {
    value as f32 // WHAT: narrowed. WHY: see above
}

/// A count as a single-precision number. // WHAT: letters or lines counted, as an f32. WHY: the spacing sums are f32, and a count past 65,535 never happens in one paragraph
fn count_f32(count: usize) -> f32 {
    u16::try_from(count).map_or(f32::from(u16::MAX), f32::from) // WHAT: exact, held at the largest a u16 can say. WHY: a checked conversion, not a cast
}

/// Works out where the editor goes for a paragraph. `to_screen` takes a point
/// in PDF space to the screen; `layout` lays out words in the window's fonts. // WHAT: the placement sums. WHY: kept apart from the window so a test can check them with real fonts
pub fn placement(
    found: &Found,
    to_screen: &dyn Fn([f64; 2]) -> egui::Pos2,
    layout: &dyn Fn(egui::text::LayoutJob) -> std::sync::Arc<egui::Galley>,
) -> Placement {
    let o = to_screen(found.to_page(found.left, found.top)); // WHAT: the first line's start on the screen. WHY: everything is placed from it
    let x = to_screen(found.to_page(found.left + 10.0, found.top)); // WHAT: ten points along. WHY: which way the text runs on the screen, and the zoom
    let y = to_screen(found.to_page(found.left, found.top + 10.0)); // WHAT: ten points up. WHY: whether up on the sheet is up on the screen
    let along = (x - o) / 10.0; // WHAT: one point along, on the screen. WHY: its length is the zoom
    let zoom = along.length(); // WHAT: screen points to a PDF point. WHY: sizes scale by it
    let level = zoom > 0.0 && along.x / zoom > 0.999 && (y - o).y < 0.0; // WHAT: running left to right, upright, on the screen. WHY: only then can a level editor sit over the words
    let cover: Vec<egui::Pos2> = found.corners().iter().map(|p| to_screen(*p)).collect(); // WHAT: the box on the screen. WHY: covered while open, and the editor goes beside it otherwise
    let size = narrow(found.size) * zoom; // WHAT: the letters' size on the screen. WHY: matched
    if !level || size < 7.0 { // WHAT: turned, upside down, or too small to read. WHY: typing over it would be unreadable or crooked
        let r = egui::Rect::from_points(&cover); // WHAT: the box's square extent. WHY: the editor goes just below it
        return Placement { // WHAT: the editor beside the words. WHY: as above
            at: egui::pos2(r.left(), r.bottom() + 8.0), // WHAT: just below the words. WHY: they stay visible while they are retyped
            size: 14.0, // WHAT: a readable size. WHY: beside the sheet, legibility is what matters
            line_height: None, // WHAT: the font's own. WHY: the same
            spacing: 0.0, // WHAT: none. WHY: the same
            width: (narrow(found.width) * zoom).clamp(240.0, 560.0), // WHAT: a comfortable width. WHY: the same
            over: false, // WHAT: beside. WHY: as above
            cover,
        };
    }
    let line_height = if found.lines.len() > 1 { Some(narrow(found.spacing) * zoom) } else { None }; // WHAT: the sheet's spacing, for more than one line. WHY: lines stack where the sheet's do
    // WHAT: the widest line, measured in the window's font at the sheet's size. WHY: the editor's letters are spaced so it runs exactly as far as the sheet's
    let reach = |words: &str, spacing: f32| { // WHAT: how far a line runs at a spacing: the end of its last letter. WHY: what the sheet's end is compared with
        let trial = Placement { at: egui::Pos2::ZERO, size, line_height, spacing, width: f32::INFINITY, over: true, cover: Vec::new() }; // WHAT: the line on its own, unwrapped. WHY: measured
        let galley = layout(job(words, &trial, egui::Color32::BLACK, f32::INFINITY)); // WHAT: laid out. WHY: measured
        galley.rows.first().and_then(|r| Some((r.row.glyphs.first()?, r.row.glyphs.iter().rev().find(|g| !g.chr.is_whitespace())?))).map_or(0.0, |(first, last)| last.pos.x + last.advance_width - first.pos.x) // WHAT: from the first letter's start to the last letter's end. WHY: the line's reach, as the sheet's is measured from its first letter
    };
    let widest = (0..found.lines.len().min(found.ends.len())).max_by(|a, b| (found.ends[*a][1] - found.ends[*a][0]).total_cmp(&(found.ends[*b][1] - found.ends[*b][0]))); // WHAT: which line is widest. WHY: fitted to it
    let mut spacing = 0.0; // WHAT: no extra spacing unless fitted. WHY: the default
    if let Some(k) = widest { // WHAT: there is a line to fit. WHY: an empty paragraph keeps no spacing
        let words = found.lines[k].trim(); // WHAT: its words. WHY: measured
        let letters = count_f32(words.chars().count().max(1)); // WHAT: how many letters. WHY: the spacing is shared among them
        let wanted = narrow(found.ends[k][1] - found.ends[k][0]) * zoom; // WHAT: how wide the sheet sets it. WHY: the target
        let (low, high) = (-0.45 * size, 0.8 * size); // WHAT: the bounds on spacing. WHY: an odd line can't make the words unreadable; a half-width CAD style still fits
        let pairs = (letters - 1.0).max(1.0); // WHAT: how many gaps between letters. WHY: egui adds the spacing once a gap, so the line grows by this much per point of spacing
        let natural = reach(words, 0.0); // WHAT: how far the window's font sets it. WHY: the starting point
        let guess = ((wanted - natural) / pairs).clamp(low, high); // WHAT: a first guess. WHY: shared among the gaps
        // WHAT: the spacing near the guess whose line ends nearest the sheet's, tried in small steps. WHY: egui places letters on its own grid, so a line's end moves in steps as the spacing changes and the best is found by looking, not by sums
        spacing = (-20_i16..=20)
            .map(|k| (guess + f32::from(k) * 0.15 / pairs).clamp(low, high)) // WHAT: forty-one spacings round the guess, a sixth of a pixel of line apart. WHY: enough to step over egui's grid either way
            .filter(|s| *s != 0.0) // WHAT: never exactly none. WHY: egui lays out unspaced text differently, so it is never compared with the rest
            .map(|s| (s, (wanted - reach(words, s)).abs())) // WHAT: each with how far off it ends. WHY: compared
            .min_by(|a, b| a.1.total_cmp(&b.1)) // WHAT: the nearest. WHY: the best fit
            .map_or(guess, |(s, _)| s); // WHAT: its spacing. WHY: used
    }
    let fits = found.lines.iter().map(|l| reach(l.trim(), spacing)).fold(0.0_f32, f32::max); // WHAT: the longest of the sheet's lines as the editor sets them. WHY: the wrap width must hold every one
    let mut p = Placement { at: egui::Pos2::ZERO, size, line_height, spacing, width: fits + 0.5 * size, over: true, cover }; // WHAT: the placement, still at the origin; it wraps just past the longest line. WHY: the editor breaks its lines where the sheet did, since a next word and its space are always wider than half the size

    let galley = layout(job(&found.as_typed(), &p, egui::Color32::BLACK, p.width)); // WHAT: the editor's words laid out. WHY: where its first baseline and first letter fall
    let (dx, dy) = galley.rows.first().and_then(|r| r.row.glyphs.first().map(|g| (r.pos.x + g.pos.x, r.pos.y + g.pos.y))).unwrap_or((0.0, size * 0.8)); // WHAT: the first letter's start and baseline in the layout. WHY: put on the sheet's
    p.at = egui::pos2(o.x - dx, o.y - dy); // WHAT: moved so they coincide. WHY: the editor's first baseline on the sheet's
    p // WHAT: the placement. WHY: the window uses it
}

/// Whether a paragraph's outline is drawn: always under the pointer, otherwise only with Text Outlines on. // WHAT: the outline rule. WHY: one place decides, and a test holds it
#[must_use]
pub fn shows_outline(under: bool, every: bool) -> bool {
    under || every // WHAT: under the pointer, or all asked for. WHY: off by default, so a busy sheet stays readable
}

/// What the paragraph is to become.
#[derive(Clone, Debug, PartialEq)]
pub struct Rewrite {
    pub text: String,
    pub size: f64,
    pub colour: [u8; 3],
    pub family: Family,
    pub bold: bool,
    pub italic: bool,
    pub align: Align,
    /// How wide it may run before it wraps, in points.
    pub width: f64,
}

impl Rewrite {
    pub fn of(found: &Found) -> Rewrite {
        Rewrite {
            text: found.as_typed(), // WHAT: the sheet's own lines. WHY: a hand-broken note keeps its breaks unless somebody changes them
            size: found.size,
            colour: found.colour,
            family: Family::Keep,
            bold: found.bold,
            italic: found.italic,
            align: found.align,
            width: found.width,
        }
    }
}

fn dot(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

/// A piece measured in its own direction's space.
struct Placed {
    run: usize,
    x: f64,
    end: f64,
    y: f64,
}

struct Line {
    runs: Vec<usize>,
    x: f64,
    end: f64,
    y: f64,
    size: f64,
    text: String,
    face: (String, bool), // WHAT: its first piece's font and weight. WHY: a bold heading is not part of the notes under it
}

/// A straight line drawn on the sheet, from one point to another, in PDF space. // WHAT: a rule. WHY: a table's rulings keep its cells apart
pub type Rule = [[f64; 2]; 2];

/// The rules lying along or across one text direction, sorted so the ones between two lines are found quickly. // WHAT: rules in the text's own space. WHY: a dense sheet has many; each check looks only near itself
struct Ruling {
    across: Vec<(f64, f64, f64)>, // WHAT: rules running along the text: how far up, and from where to where along. WHY: they separate rows, sorted by how far up
    down: Vec<(f64, f64, f64)>, // WHAT: rules running up the text: how far along, and from where to where up. WHY: they separate columns, sorted by how far along
}

impl Ruling {
    /// The rules in one direction's space. // WHAT: projected and sorted. WHY: checked below
    fn of(rules: &[Rule], along: [f64; 2], up: [f64; 2]) -> Ruling {
        let (mut across, mut down) = (Vec::new(), Vec::new()); // WHAT: the two kinds. WHY: filled below
        for [a, b] in rules { // WHAT: each rule. WHY: sorted into a kind
            let (ax, ay, bx, by) = (dot(*a, along), dot(*a, up), dot(*b, along), dot(*b, up)); // WHAT: its ends in the text's space. WHY: compared there
            let (dx, dy) = ((bx - ax).abs(), (by - ay).abs()); // WHAT: how far it runs each way. WHY: which kind it is
            if dx >= 2.0 && dy <= 0.05 * dx { // WHAT: long and level. WHY: a row's rule
                across.push((f64::midpoint(ay, by), ax.min(bx), ax.max(bx))); // WHAT: kept. WHY: separates rows
            } else if dy >= 2.0 && dx <= 0.05 * dy { // WHAT: long and upright. WHY: a column's rule
                down.push((f64::midpoint(ax, bx), ay.min(by), ay.max(by))); // WHAT: kept. WHY: separates columns
            }
        }
        across.sort_by(|p, q| p.0.total_cmp(&q.0)); // WHAT: by height. WHY: searched by it
        down.sort_by(|p, q| p.0.total_cmp(&q.0)); // WHAT: by place along. WHY: searched by it
        Ruling { across, down } // WHAT: both kinds. WHY: searched by the grouping
    }

    /// Whether a rule runs along the text strictly between two heights, over the stretch from `x0` to `x1`. // WHAT: a row rule between two lines. WHY: they are two cells, not one paragraph
    fn between_rows(&self, low: f64, high: f64, x0: f64, x1: f64) -> bool {
        let from = self.across.partition_point(|r| r.0 <= low); // WHAT: the first rule above `low`. WHY: a sorted search
        self.across[from..].iter().take_while(|r| r.0 < high).any(|r| r.1 < x1 - 0.5 && r.2 > x0 + 0.5) // WHAT: one under `high` that overlaps the stretch. WHY: the rule really is between them
    }

    /// Whether a rule runs up the text strictly between two places along it, over the height from `y0` to `y1`. // WHAT: a column rule between two pieces. WHY: they are two cells, not one line
    fn between_columns(&self, left: f64, right: f64, y0: f64, y1: f64) -> bool {
        let from = self.down.partition_point(|r| r.0 <= left); // WHAT: the first rule past `left`. WHY: a sorted search
        self.down[from..].iter().take_while(|r| r.0 < right).any(|r| r.1 < y1 && r.2 > y0) // WHAT: one before `right` that spans the letters. WHY: the rule really is between them
    }
}

/// The paragraphs on a page, from its pieces of text, with nothing drawn on it. // WHAT: grouping without rules. WHY: the tests of grouping alone
#[must_use]
pub fn paragraphs(runs: &[Run]) -> Vec<Found> {
    paragraphs_ruled(runs, &[]) // WHAT: no rules. WHY: the same grouping
}

/// The pieces of one direction read into lines: pieces on one baseline, close enough to read as one, top to bottom. // WHAT: lines from pieces. WHY: split out of `paragraphs_ruled` so each step reads on its own
fn read_lines(runs: &[Run], members: &[usize], along: [f64; 2], up: [f64; 2], ruling: &Ruling) -> Vec<Line> {
    let mut placed: Vec<Placed> = members
        .iter()
        .map(|&i| {
            let r = &runs[i];
            let x = dot(r.origin, along);
            Placed { run: i, x, end: x + r.advance.max(0.0), y: dot(r.origin, up) }
        })
        .collect();
    // Top to bottom, then left to right.
    placed.sort_by(|a, b| b.y.total_cmp(&a.y).then(a.x.total_cmp(&b.x)));

    // Lines: pieces on one baseline, close enough to read as one.
    let mut lines: Vec<Line> = Vec::new();
    for p in placed {
        let r = &runs[p.run];
        let joined = lines.iter_mut().rev().take(12).find(|l| {
            (l.y - p.y).abs() < 0.35 * l.size.min(r.size)
                && (r.size / l.size) > 0.8
                && (r.size / l.size) < 1.25
                && p.x - l.end < 1.2 * l.size
                && p.x > l.x - 0.5 * l.size
                && !ruling.between_columns(l.end - 0.1 * l.size, p.x + 0.1 * l.size, p.y - 0.2 * r.size, p.y + 0.7 * r.size) // WHAT: no column rule between them. WHY: two cells of a table on one baseline are two pieces of text
        });
        match joined {
            Some(line) => {
                let gap = p.x - line.end;
                if gap > 0.22 * line.size && !line.text.ends_with(' ') && !r.text.starts_with(' ') {
                    line.text.push(' ');
                }
                line.text.push_str(&r.text);
                line.runs.push(p.run);
                line.end = line.end.max(p.end);
            }
            None => lines.push(Line {
                runs: vec![p.run],
                x: p.x,
                end: p.end,
                y: p.y,
                size: r.size,
                text: r.text.clone(),
                face: (r.font.clone(), r.bold), // WHAT: its font and weight. WHY: compared when lines are stacked
            }),
        }
    }
    lines.sort_by(|a, b| b.y.total_cmp(&a.y).then(a.x.total_cmp(&b.x)));
    lines
}

/// Lines gathered into paragraphs: lines of one size, stacked at one spacing, lined up, with no rule between them. // WHAT: paragraphs from lines, as lists of line numbers. WHY: split out of `paragraphs_ruled` so each step reads on its own
fn group_lines(lines: &[Line], ruling: &Ruling) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let home = groups.iter_mut().rev().take(24).find(|g| {
            let last = &lines[*g.last().unwrap()];
            let first = &lines[g[0]];
            let step = last.y - line.y;
            let size_ok = (line.size / last.size) > 0.85 && (line.size / last.size) < 1.18;
            let spacing_ok = step > 0.8 * last.size && step < 2.2 * last.size;
            let same_spacing = g.len() < 2 || {
                let before = &lines[g[g.len() - 2]];
                ((before.y - last.y) - step).abs() < 0.35 * last.size
            };
            let (left, right) = g.iter().fold((f64::MAX, f64::MIN), |(l, r), k| {
                (l.min(lines[*k].x), r.max(lines[*k].end))
            });
            let overlaps = line.x < right + last.size && line.end > left - last.size;
            let lined_up = (line.x - first.x).abs() < 1.5 * last.size
                || (f64::midpoint(line.x, line.end) - f64::midpoint(first.x, first.end)).abs() < 1.0 * last.size
                || (line.end - first.end).abs() < 1.0 * last.size;
            // The next note in a numbered list is its own paragraph, even
            // set at the same spacing as the one before it.
            let next_item = starts_an_item(&line.text) && ends_a_sentence(&last.text);
            let same_face = line.face == last.face; // WHAT: the same font and weight. WHY: a bold heading or a different style is its own paragraph
            let (x0, x1) = (line.x.max(left), line.end.min(right)); // WHAT: where the line and the paragraph overlap along. WHY: a rule there separates them
            let ruled = ruling.between_rows(line.y + 0.75 * line.size, last.y - 0.25 * last.size, x0.min(x1), x0.max(x1)); // WHAT: a rule between the paragraph's last line and this one. WHY: ruled rows of a table are cells
            size_ok && spacing_ok && same_spacing && overlaps && lined_up && !next_item && same_face && !ruled // WHAT: every test passed. WHY: only then is it the same paragraph
        });
        match home {
            Some(g) => g.push(i),
            None => groups.push(vec![i]),
        }
    }
    groups
}

/// The paragraphs on a page, from its pieces of text and the straight lines
/// drawn on it: no line or paragraph crosses a ruled line, and a change of
/// font or weight starts a new paragraph. // WHAT: grouping that respects tables and headings. WHY: a schedule's column, header and all, came up as one paragraph and would be reflowed as one
///
/// # Panics
/// Never for the groups `group_lines` makes: each holds at least one line and each line at least one run, so the first-element reads cannot fail.
pub fn paragraphs_ruled(runs: &[Run], rules: &[Rule]) -> Vec<Found> {
    // Each direction on its own: a sheet can have notes running three ways.
    let mut directions: Vec<([f64; 2], Vec<usize>)> = Vec::new();
    for (i, run) in runs.iter().enumerate() {
        if run.text.trim().is_empty() || run.size <= 0.0 {
            continue;
        }
        if ![run.size, run.advance, run.origin[0], run.origin[1], run.along[0], run.along[1]].iter().all(|v| v.is_finite()) { // WHAT: a piece whose place, size or way isn't a number. WHY: a NaN way matches no other, so each became its own direction and a hostile sheet slowed Edit Text to a crawl (review, 2026-11-30)
            continue; // WHAT: left out. WHY: it can't be set back where it was anyway
        }
        match directions.iter_mut().find(|(d, _)| dot(*d, run.along) > 0.9998) {
            Some((_, members)) => members.push(i),
            None => directions.push((run.along, vec![i])),
        }
    }
    let mut out = Vec::new();
    for (along, members) in directions {
        let up = [-along[1], along[0]];
        let ruling = Ruling::of(rules, along, up); // WHAT: the rules in this direction's space. WHY: lines and paragraphs never cross one
        let lines = read_lines(runs, &members, along, up, &ruling); // WHAT: this direction's lines. WHY: grouped below
        let groups = group_lines(&lines, &ruling); // WHAT: the lines gathered into paragraphs. WHY: each becomes one found paragraph

        for g in groups {
            let first = &lines[g[0]];
            let left = g.iter().map(|k| lines[*k].x).fold(f64::MAX, f64::min);
            let right = g.iter().map(|k| lines[*k].end).fold(f64::MIN, f64::max);
            let size = first.size;
            let spacing = if g.len() > 1 {
                (first.y - lines[*g.last().unwrap()].y) / (g.len() - 1) as f64
            } else {
                size * 1.2
            };
            let align = if g.len() < 2 {
                Align::Left
            } else {
                let spread = |f: &dyn Fn(&Line) -> f64| {
                    let values: Vec<f64> = g.iter().map(|k| f(&lines[*k])).collect();
                    values.iter().cloned().fold(f64::MIN, f64::max) - values.iter().cloned().fold(f64::MAX, f64::min)
                };
                let lefts = spread(&|l: &Line| l.x);
                let centres = spread(&|l: &Line| (l.x + l.end) * 0.5);
                let rights = spread(&|l: &Line| l.end);
                if lefts <= 0.5 * size || (lefts <= centres && lefts <= rights) {
                    Align::Left
                } else if centres <= rights {
                    Align::Centre
                } else {
                    Align::Right
                }
            };
            let run_order: Vec<usize> = g.iter().flat_map(|k| lines[*k].runs.clone()).collect();
            let sample = &runs[run_order[0]];
            out.push(Found {
                pieces: run_order.iter().map(|i| (runs[*i].text.clone(), runs[*i].origin)).collect(),
                objects: run_order.iter().map(|i| runs[*i].object).collect(),
                lines: g.iter().map(|k| lines[*k].text.clone()).collect(),
                along,
                up,
                left,
                top: first.y,
                width: (right - left).max(size),
                spacing,
                size,
                colour: sample.colour,
                font: sample.font.clone(),
                bold: sample.bold,
                italic: sample.italic,
                align,
                ends: g.iter().map(|k| [lines[*k].x, lines[*k].end]).collect(), // WHAT: each line's start and end. WHY: the editor's letters are fitted to them
                held: run_order.iter().any(|i| runs[*i].held), // WHAT: any piece in a form. WHY: then the whole paragraph is held
            });
        }
    }
    out
}

/// Words wrapped to a width, keeping the line breaks that were typed. A word
/// wider than the width gets a line of its own rather than being cut.
pub fn wrap(text: &str, width: f64, measure: &dyn Fn(&str) -> f64) -> Vec<String> {
    let mut out = Vec::new();
    for typed in text.split('\n') {
        let mut line = String::new();
        for word in typed.split_whitespace() {
            let tried = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if !line.is_empty() && measure(&tried) > width + 0.01 {
                out.push(std::mem::take(&mut line));
                line = word.to_string();
            } else {
                line = tried;
            }
        }
        out.push(line);
    }
    // No empty line at the very end from a trailing Enter.
    while out.len() > 1 && out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out
}

/// Where each new line starts, in PDF space: the paragraph's left edge (or
/// its middle, or its right, as it is aligned), its first baseline, then one
/// spacing down for each line after.
pub fn origins(found: &Found, widths: &[f64], align: Align, width: f64, spacing: f64) -> Vec<[f64; 2]> {
    widths
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let x = match align {
                Align::Left => found.left,
                Align::Centre => found.left + (width - w) * 0.5,
                Align::Right => found.left + width - w,
            };
            found.to_page(x, found.top - spacing * i as f64)
        })
        .collect()
}

/// Whether a line begins a numbered or lettered note: "2. ", "12) ", "B. ",
/// "(3) ", "(c) ", or a bullet.
pub fn starts_an_item(line: &str) -> bool {
    let t = line.trim_start();
    if t.starts_with(['\u{2022}', '\u{2013}', '-', '*']) && t.chars().nth(1).is_some_and(char::is_whitespace) {
        return true;
    }
    let (inner, rest) = match t.strip_prefix('(') {
        Some(after) => match after.find(')') {
            Some(close) => (&after[..close], &after[close + 1..]),
            None => return false,
        },
        None => match t.find(['.', ')']) {
            Some(end) => (&t[..end], &t[end + 1..]),
            None => return false,
        },
    };
    let marker = (!inner.is_empty() && inner.len() <= 3 && inner.chars().all(|c| c.is_ascii_digit()))
        || (inner.len() == 1 && inner.chars().all(|c| c.is_ascii_alphabetic()));
    marker && rest.starts_with(char::is_whitespace)
}

/// Whether a line finishes what it was saying.
fn ends_a_sentence(line: &str) -> bool {
    line.trim_end().ends_with(['.', ':', ';'])
}

/// Whether a font that was cut down to what the drawing used can set these
/// words: every letter in them has to be one it already had.
pub fn can_set(words: &str, had: &std::collections::HashSet<char>) -> bool {
    words.chars().filter(|c| !c.is_whitespace()).all(|c| had.contains(&c))
}

/// The fonts on a sheet that are in the file whole, by the name pdfium gives
/// them. One cut down to the letters the drawing used has a tag in front of
/// its name, on it or on the font inside it, and isn't among these. pdfium
/// gives a cut-down font's name without its tag, so a name that is on the
/// sheet both whole and cut down (a whole Arial put in by an earlier edit next
/// to the drawing's own cut-down `ArialMT`) can't be told apart by name, and is
/// left out too: a cut-down font is never trusted with letters it lacks.
pub fn whole_fonts(file: &pdf::Document, page: u32) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    let mut cut: Vec<String> = Vec::new(); // WHAT: the cut-down fonts' names without their tags. WHY: the same name whole is not trusted
    let Some(dict) = file.page(page as usize) else { return out };
    let resources = file.page_attr(&dict, "Resources");
    let Some(resources) = resources.as_dict() else { return out };
    let fonts = file.at(resources, "Font");
    let Some(fonts) = fonts.as_dict() else { return out };
    let name_of = |d: &pdf::Dict| d.get("BaseFont").and_then(|o| o.as_name()).map(|n| n.as_str().to_string());
    for (_, value) in fonts.iter() {
        let font = file.follow(value);
        let Some(font) = font.as_dict() else { continue };
        let Some(name) = name_of(font) else { continue };
        let inner = file.at(font, "DescendantFonts");
        let inner_cut = inner
            .as_array()
            .and_then(|a| a.first())
            .map(|d| file.follow(d))
            .and_then(|d| d.as_dict().and_then(name_of))
            .is_some_and(|n| is_subset(&n));
        if !is_subset(&name) && !inner_cut {
            out.insert(name);
        } else {
            cut.push(crate::fontshelf::untagged(&name).to_string()); // WHAT: its name as pdfium gives it. WHY: removed from the trusted below
        }
    }
    for name in &cut { // WHAT: each cut-down font's name. WHY: a whole font of the same name can't be told from it by name
        out.remove(name); // WHAT: not trusted. WHY: the same
    }
    out
}

/// Whether a font's name says it was cut down to the letters used: six
/// capital letters and a plus sign in front, which is how every PDF writer
/// marks a subset.
pub fn is_subset(font: &str) -> bool {
    let b = font.as_bytes();
    b.len() > 7 && b[6] == b'+' && b[..6].iter().all(|c| c.is_ascii_uppercase())
}

/// A paragraph on the sheet being changed.
pub struct Rewording {
    pub page: u32,
    pub found: Found,
    pub rewrite: Rewrite,
    /// Sent to be written, and not back yet.
    pub running: bool,
    pub job: u64,
    /// The file as it was when the words were sent, so a save somewhere else
    /// in the meantime isn't written over.
    pub on_disk: Option<crate::sheet::Stamp>,
    pub error: Option<String>,
}

impl crate::app::App {
    /// Asks for the paragraphs on the sheet in view, once.
    pub fn want_paragraphs(&mut self) {
        let Some(doc) = self.doc_mut() else { return };
        let page = doc.page;
        if doc.paragraphs.contains_key(&page) || !doc.paragraphs_asked.insert(page) {
            return;
        }
        let id = doc.id;
        self.svc.send(crate::render::ToWorker::Paragraphs { doc: id, page });
    }

    /// The paragraph under a point on the screen, on the sheet in view.
    pub fn paragraph_at(&self, pointer: egui::Pos2) -> Option<usize> {
        let doc = self.doc()?;
        let found = doc.paragraphs.get(&doc.page)?;
        let s = doc.view.to_sheet(pointer);
        let at = doc.frame().to_pdf([s[0] as f64, s[1] as f64]);
        found.iter().position(|f| f.holds(at))
    }

    /// The Edit Text tool on the sheet: show what can be changed, and open
    /// what is clicked.
    pub fn edit_text_input(&mut self, ui: &egui::Ui, response: &egui::Response, pointer: egui::Pos2) {
        if self.rewording.is_some() {
            return;
        }
        self.want_paragraphs();
        self.text_under = self.paragraph_at(pointer);
        if self.text_under.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        if !response.clicked() {
            return;
        }
        let Some(doc) = self.doc() else { return };
        if doc.paragraphs.get(&doc.page).is_none() {
            self.status = "Still reading the words on this sheet.".into();
            return;
        }
        let Some(index) = self.text_under else {
            self.status = "There are no words there to change. Drawings from CAD often have \
                           their lettering as lines, which can't be retyped; a white-filled box \
                           over them and a text box on top is the way to change those."
                .into();
            return;
        };
        if doc.locked.is_some() {
            self.error = Some(
                "This drawing is locked with a password, and its words can't be changed \
                 in place. Save an unlocked copy first."
                    .into(),
            );
            return;
        }
        if doc.read_only {
            self.error = Some("This drawing is read-only. Save As somewhere you can write first.".into());
            return;
        }
        let page = doc.page;
        let Some(found) = doc.paragraphs.get(&page).and_then(|f| f.get(index)).cloned() else {
            return;
        };
        if found.held { // WHAT: words inside a form. WHY: shown so nobody wonders where they went, but not opened for typing
            self.status = crate::render::HELD.to_string(); // WHAT: says why and what to do instead. WHY: the same sentence the worker gives
            return; // WHAT: nothing opened. WHY: the same
        }
        self.rewording = Some(Rewording {
            page,
            rewrite: Rewrite::of(&found),
            found,
            running: false,
            job: 0,
            on_disk: None,
            error: None,
        });
    }

    /// Outlines what can be changed while the tool is in hand: the paragraph
    /// under the pointer always, and every other one faintly only when Text
    /// Outlines is on. Words inside a form are outlined grey: seen, not
    /// changed. // WHAT: Edit Text's boxes. WHY: a box round every note on a busy sheet buried the drawing, so they are off unless asked for
    pub fn paint_paragraphs(&self, painter: &egui::Painter) {
        if self.tool != crate::app::Tool::EditText {
            return;
        }
        let Some(doc) = self.doc() else { return };
        let Some(found) = doc.paragraphs.get(&doc.page) else { return };
        let frame = doc.frame();
        let every = self.prefs.text_outlines; // WHAT: every box, or only the one under the pointer. WHY: the Text Outlines switch
        for (i, f) in found.iter().enumerate() {
            if self.rewording.as_ref().is_some_and(|r| r.found == *f) {
                continue;
            }
            let under = self.text_under == Some(i); // WHAT: under the pointer. WHY: always outlined
            if !shows_outline(under, every) { // WHAT: not under the pointer and the outlines are off. WHY: nothing drawn, the drawing stays clear
                continue; // WHAT: next. WHY: the same
            }
            let points: Vec<egui::Pos2> = f
                .corners()
                .iter()
                .map(|p| {
                    let s = frame.to_sheet(*p);
                    doc.view.to_screen([s[0] as f32, s[1] as f32])
                })
                .collect();
            let (r, g, b) = if f.held { (150, 150, 150) } else { (90, 170, 255) }; // WHAT: grey for words in a form, blue for words that can change. WHY: the box says which before the click does
            if under {
                painter.add(egui::Shape::convex_polygon(
                    points.clone(),
                    egui::Color32::from_rgba_unmultiplied(r, g, b, 28), // WHAT: a faint fill in the outline's colour. WHY: marks the one a click opens
                    egui::Stroke::NONE,
                ));
            }
            painter.add(egui::Shape::closed_line(
                points,
                egui::Stroke::new(
                    if under { 1.6_f32 } else { 0.8_f32 }, // WHAT: the line width written as f32. WHY: a bare float there leans on the f32 fallback the compiler is retiring (float_literal_f32_fallback).
                    egui::Color32::from_rgba_unmultiplied(r, g, b, if under { 255 } else { 110 }), // WHAT: plain under the pointer, faint otherwise. WHY: the one about to open stands out
                ),
            ));
        }
    }

    /// The paragraph open for changing: its words, typed on the sheet where
    /// they are, and a strip above for the size, the font and the rest.
    pub fn reword_window(&mut self, ctx: &egui::Context) {
        let Some(mut r) = self.rewording.take() else { return };
        let theme = self.chrome.theme;
        let Some(doc) = self.doc() else { return };
        if doc.page != r.page {
            // Gone to another sheet: let go without changing anything.
            return;
        }
        let frame = doc.frame();
        let to_screen = |p: [f64; 2]| { let s = frame.to_sheet(p); doc.view.to_screen([narrow(s[0]), narrow(s[1])]) }; // WHAT: PDF space to the screen. WHY: the editor is placed over the words as they are shown
        let mut place = placement(&r.found, &to_screen, &|j| ctx.fonts(|f| f.layout_job(j))); // WHAT: where the editor goes and how its words are set. WHY: so the typed words sit over the sheet's
        if place.over { // WHAT: over the words. WHY: a size typed in the strip scales the editor with it
            let k = narrow(r.rewrite.size / r.found.size.max(0.1)); // WHAT: how much bigger it is now. WHY: the editor follows the size being set
            place.size *= k; // WHAT: the letters. WHY: the same
            place.spacing *= k; // WHAT: the spacing. WHY: the same
            place.line_height = place.line_height.map(|h| h * k); // WHAT: the lines. WHY: the same
        }
        let area = egui::Rect::from_points(&place.cover); // WHAT: the box's square extent on the screen. WHY: the settings strip goes above it
        let inset = f32::from(EDITOR_MARGIN) + EDITOR_STROKE; // WHAT: how far the frame stands out from the words. WHY: the frame is set back so the words stay where placed
        let ink = egui::Color32::from_rgb(r.rewrite.colour[0], r.rewrite.colour[1], r.rewrite.colour[2]);
        let mut done = false;
        let mut cancel = false;
        // Ctrl+Enter finishes and Escape lets go. Taken before the words see
        // them, so neither becomes part of what is typed.
        if !r.running {
            ctx.input_mut(|i| {
                cancel |= i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
                done |= i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter);
            });
        }
        if cancel && !r.running {
            self.status = "Nothing was changed.".into();
            // Drawn once more without the box, so the next click lands on
            // the sheet and not on where the box was.
            ctx.request_repaint();
            return;
        }

        // The strip of settings, just above the words.
        egui::Area::new(egui::Id::new(("reword-strip", r.page)))
            .order(egui::Order::Foreground)
            .fixed_pos(area.left_top() - egui::vec2(0.0, 40.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.add_enabled_ui(!r.running, |ui| {
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("reword-font")
                                .selected_text(if r.rewrite.family == Family::Keep {
                                    Family::Keep.name().to_string()
                                } else {
                                    r.rewrite.family.name().to_string()
                                })
                                .width(110.0)
                                .show_ui(ui, |ui| {
                                    for family in Family::ALL {
                                        ui.selectable_value(&mut r.rewrite.family, *family, family.name());
                                    }
                                });
                            ui.add(
                                egui::DragValue::new(&mut r.rewrite.size)
                                    .range(2.0..=144.0)
                                    .speed(0.1)
                                    .suffix(" pt"),
                            );
                            ui.toggle_value(&mut r.rewrite.bold, egui::RichText::new("B").strong())
                                .on_hover_text("Bold. Sets it in a standard font.");
                            ui.toggle_value(&mut r.rewrite.italic, egui::RichText::new("I").italics())
                                .on_hover_text("Italic. Sets it in a standard font.");
                            let mut rgb = r.rewrite.colour;
                            if egui::widgets::color_picker::color_edit_button_srgb(ui, &mut rgb).changed() {
                                r.rewrite.colour = rgb;
                            }
                            for align in Align::ALL {
                                ui.selectable_value(&mut r.rewrite.align, *align, align.name());
                            }
                            ui.separator();
                            if ui.button("Done").clicked() {
                                done = true;
                            }
                            if ui.button("Cancel").clicked() {
                                cancel = true;
                            }
                            if r.running {
                                ui.spinner();
                            }
                        });
                    });
                    // WHAT: bold or italic changed with "Its own font" kept. WHY: the writer looks for the same family's bold or italic on this computer first, and only then a standard font, saying which it used
                    if let Some(why) = &r.error {
                        ui.colored_label(egui::Color32::from_rgb(235, 120, 120), why);
                    }
                });
            });

        // The words, where they are, over a sheet of paper that hides the old.
        if place.over { // WHAT: typed over the words. WHY: the old words under the box are hidden, all of them, even where the editor is narrower
            ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::new(("reword-cover", r.page)))).add(egui::Shape::convex_polygon(place.cover.clone(), egui::Color32::WHITE, egui::Stroke::NONE)); // WHAT: white over the paragraph's own box. WHY: the old words don't show through beside the new
        }
        let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap: f32| ui.fonts(|f| f.layout_job(job(text.as_str(), &place, ink, wrap))); // WHAT: the editor's words in the placed size and spacing. WHY: line for line over the sheet's
        egui::Area::new(egui::Id::new(("reword-words", r.page)))
            .order(egui::Order::Foreground)
            .fixed_pos(place.at - egui::vec2(inset, inset)) // WHAT: the frame, set back from the words. WHY: the words land on the sheet's
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(egui::Color32::WHITE)
                    .stroke(egui::Stroke::new(EDITOR_STROKE, theme.accent)) // WHAT: a thin outline. WHY: part of the inset the words are placed by
                    .inner_margin(egui::Margin::same(EDITOR_MARGIN)) // WHAT: the inner margin. WHY: part of the inset
                    .show(ui, |ui| {
                        let typed = ui.add_enabled(
                            !r.running,
                            egui::TextEdit::multiline(&mut r.rewrite.text)
                                .frame(false)
                                .margin(egui::Margin::ZERO) // WHAT: no margin of its own. WHY: its words start exactly where placed
                                .layouter(&mut layouter) // WHAT: the placed size and spacing. WHY: the same
                                .desired_width(place.width) // WHAT: the paragraph's width. WHY: wraps where the sheet's lines did
                                .desired_rows(r.found.lines.len().max(1)),
                        );
                        if !r.running {
                            typed.request_focus();
                        }
                    });
            });

        if cancel && !r.running {
            self.status = "Nothing was changed.".into();
            ctx.request_repaint();
            return;
        }
        if done && !r.running {
            if r.rewrite.text.trim().is_empty() {
                r.error = Some("Type the words, or Cancel to leave them as they were.".into());
            } else if r.rewrite == Rewrite::of(&r.found) {
                self.status = "Nothing was changed.".into();
                ctx.request_repaint();
                return;
            } else {
                // Markups not yet written into the file go in first, so the
                // words are changed in the file as it really is.
                if self.doc().is_some_and(|d| d.dirty) {
                    self.save_now();
                }
                let Some((id, path)) = self.doc().map(|d| (d.id, d.path.clone())) else { return };
                self.reword_task += 1;
                r.job = self.reword_task;
                r.running = true;
                r.error = None;
                r.on_disk = crate::sheet::stamp(&path);
                self.svc.send(crate::render::ToWorker::Rewrite {
                    doc: id,
                    job: r.job,
                    page: r.page,
                    found: Box::new(r.found.clone()),
                    rewrite: Box::new(r.rewrite.clone()),
                });
                self.status = "Writing the words into the drawing…".into();
            }
        }
        self.rewording = Some(r);
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    /// The worker's answer: the file with the words changed in it, or why
    /// they weren't.
    pub fn rewritten(&mut self, id: u64, job: u64, page: u32, result: Result<(Vec<u8>, String), String>) {
        let Some(mut r) = self.rewording.take() else { return };
        if r.job != job {
            self.rewording = Some(r);
            return;
        }
        r.running = false;
        let (bytes, said) = match result {
            Ok(done) => done,
            Err(why) => {
                r.error = Some(why);
                self.rewording = Some(r);
                return;
            }
        };
        let Some(doc) = self.docs.iter_mut().find(|d| d.id == id) else { return };
        if crate::sheet::stamp(&doc.path) != r.on_disk {
            r.error = Some(
                "The drawing was saved from somewhere else while the words were being written, \
                 so they weren't. Click Done again."
                    .into(),
            );
            self.rewording = Some(r);
            return;
        }
        let fresh = doc.read_again(bytes.clone());
        let page_ref = doc.file.pages().get(page as usize).copied();
        let sides = page_ref.and_then(|p| crate::sheet::Drawing::either_side(&doc.file, &fresh, p));
        if let Err(why) = crate::sheet::write_into_place(&doc.path, &bytes) {
            r.error = Some(why);
            self.rewording = Some(r);
            return;
        }
        doc.file = fresh;
        doc.on_disk = crate::sheet::stamp(&doc.path);
        if let (Some(page_ref), Some((before, after))) = (page_ref, sides) {
            doc.undo.push(crate::sheet::Step {
                what: "Change the words".into(),
                marks: doc.marks.clone(),
                file: Some(crate::sheet::PageSwap { page: page_ref, before, after }),
                sheets: None,
            });
            if doc.undo.len() > crate::sheet::REMEMBERED_STEPS {
                doc.undo.remove(0);
            }
            doc.redo.clear();
        }
        doc.redraw.insert(page);
        doc.paragraphs.remove(&page);
        doc.paragraphs_asked.remove(&page);
        doc.geometry.remove(&page);
        doc.geometry_asked.remove(&page);
        self.text_under = None;
        self.status = format!("{said} Undo puts them back.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(object: usize, text: &str, x: f64, y: f64, size: f64) -> Run {
        Run {
            object,
            text: text.into(),
            origin: [x, y],
            along: [1.0, 0.0],
            size,
            advance: text.chars().count() as f64 * size * 0.5,
            colour: [0, 0, 0],
            font: "Helvetica".into(),
            bold: false,
            italic: false,
            held: false, // WHAT: on the sheet itself. WHY: the usual case
        }
    }

    #[test]
    fn outlines_are_off_unless_somebody_asks_for_them() { // WHAT: the outlines switch and its default. WHY: the boxes stay away unless asked for
        assert!(!crate::prefs::Prefs::default().text_outlines, "a new seat outlines only under the pointer"); // WHAT: off by default. WHY: what Arc Valley asked for
        let older: crate::prefs::Prefs = serde_json::from_str("{}").expect("an empty settings file reads"); // WHAT: settings from before the switch. WHY: they must not turn the boxes on
        assert!(!older.text_outlines, "settings written before the switch outline everything"); // WHAT: still off. WHY: the same
        assert!(shows_outline(true, false), "the paragraph under the pointer is always outlined"); // WHAT: hover shows. WHY: you see what a click opens
        assert!(!shows_outline(false, false), "with outlines off, other paragraphs are outlined"); // WHAT: nothing else. WHY: the drawing stays clear
        assert!(shows_outline(false, true), "with outlines on, other paragraphs aren't outlined"); // WHAT: all on request. WHY: the switch works
    }

    #[test]
    fn a_numbered_note_in_three_lines_is_one_paragraph() {
        let runs = vec![
            run(0, "1. ALL STRUCTURAL STEEL SHALL", 100.0, 700.0, 10.0),
            run(1, "CONFORM TO ASTM A992 UNLESS", 100.0, 688.0, 10.0),
            run(2, "NOTED OTHERWISE.", 100.0, 676.0, 10.0),
            // The next note, after a bigger gap.
            run(3, "2. BOLTS SHALL BE A325-N.", 100.0, 650.0, 10.0),
            // A title, somewhere else and bigger.
            run(4, "GENERAL NOTES", 400.0, 740.0, 18.0),
        ];
        let found = paragraphs(&runs);
        assert_eq!(found.len(), 3, "{found:#?}");
        let note = found.iter().find(|f| f.objects == vec![0, 1, 2]).expect("the first note");
        assert_eq!(note.text(), "1. ALL STRUCTURAL STEEL SHALL CONFORM TO ASTM A992 UNLESS NOTED OTHERWISE.");
        assert!((note.spacing - 12.0).abs() < 1e-9);
        assert_eq!(note.align, Align::Left);
        assert!(found.iter().any(|f| f.objects == vec![3]));
        assert!(found.iter().any(|f| f.lines == vec!["GENERAL NOTES".to_string()]));
    }

    #[test]
    fn the_next_numbered_note_is_its_own_paragraph_even_close_up() {
        let runs = vec![
            run(0, "1. ALL STRUCTURAL STEEL SHALL CONFORM", 100.0, 700.0, 10.0),
            run(1, "TO ASTM A572 GRADE 50.", 100.0, 688.0, 10.0),
            run(2, "2. BOLTS SHALL BE A325-N.", 100.0, 676.0, 10.0),
            run(3, "3. SEE DETAIL 4 FOR", 100.0, 664.0, 10.0),
            run(4, "2. PLACES.", 100.0, 652.0, 10.0),
        ];
        let found = paragraphs(&runs);
        let groups: Vec<Vec<usize>> = found.iter().map(|f| f.objects.clone()).collect();
        assert!(groups.contains(&vec![0, 1]), "{groups:?}");
        assert!(groups.contains(&vec![2]), "{groups:?}");
        // A line that only looks like a number, after one that runs on.
        assert!(groups.contains(&vec![3, 4]), "{groups:?}");
        assert!(starts_an_item("(c) GROUT"));
        assert!(starts_an_item("B. ANCHOR RODS"));
        assert!(!starts_an_item("W12X26 BEAM"));
        assert!(!starts_an_item("3/4\" DIA."));
    }

    #[test]
    fn only_fonts_put_in_whole_are_trusted_with_new_letters() {
        let bodies = [
            "<</Type/Catalog/Pages 2 0 R>>",
            "<</Type/Pages/Kids[3 0 R]/Count 1/Resources<</Font<</F1 4 0 R/F2 5 0 R/F3 6 0 R>>>>>>",
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]>>",
            "<</Type/Font/Subtype/TrueType/BaseFont/Arial>>",
            "<</Type/Font/Subtype/TrueType/BaseFont/ABCDEF+Calibri>>",
            "<</Type/Font/Subtype/Type0/BaseFont/Romans-Identity-H/DescendantFonts[7 0 R]>>",
            "<</Type/Font/Subtype/CIDFontType2/BaseFont/GHIJKL+Romans>>",
        ];
        let mut file = b"%PDF-1.5\n".to_vec();
        let mut offsets = Vec::new();
        for (i, body) in bodies.iter().enumerate() {
            offsets.push(file.len());
            file.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
        }
        let table = file.len();
        file.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes());
        for offset in &offsets {
            file.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        file.extend_from_slice(
            format!("trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{table}\n%%EOF\n", bodies.len() + 1).as_bytes(),
        );
        let whole = whole_fonts(&pdf::Document::from_bytes(file.clone()), 0);
        assert_eq!(whole.into_iter().collect::<Vec<_>>(), vec!["Arial".to_string()]);
        // WHAT: the same sheet with a cut-down Arial beside the whole one. WHY: pdfium names both "Arial", so neither is trusted
        let text = String::from_utf8_lossy(&file).replace("/BaseFont/ABCDEF+Calibri", "/BaseFont/ABCDEF+Arial  "); // WHAT: Calibri's slot made a cut-down Arial, the same length. WHY: the xref offsets stay right
        let whole = whole_fonts(&pdf::Document::from_bytes(text.into_bytes()), 0); // WHAT: read again. WHY: checked
        assert!(whole.is_empty(), "a name both whole and cut down was trusted: {whole:?}"); // WHAT: nothing trusted. WHY: the guard
    }

    #[test]
    fn letters_set_one_at_a_time_come_back_as_words() {
        // CAD programs often write every letter as its own piece.
        let mut runs = Vec::new();
        let mut x = 100.0;
        for (i, c) in "W12X26".chars().enumerate() {
            runs.push(run(i, &c.to_string(), x, 500.0, 10.0));
            x += 5.0;
        }
        x += 5.0; // a word space
        for (i, c) in "BEAM".chars().enumerate() {
            runs.push(run(10 + i, &c.to_string(), x, 500.0, 10.0));
            x += 5.0;
        }
        let found = paragraphs(&runs);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].text(), "W12X26 BEAM");
    }

    #[test]
    fn a_ruled_table_is_read_cell_by_cell() { // WHAT: row rules split a table into cells. WHY: the sample set's schedules read as columns
        // WHAT: a two-column schedule, rows 12 points apart with a rule between each, the way a sheet index is drawn. WHY: it came up as one paragraph per column, header and all
        let mut runs = vec![run(0, "SHEET", 100.0, 512.0, 6.0), run(1, "TITLE", 150.0, 512.0, 6.0)]; // WHAT: the header row. WHY: bold in real sets; plain here, the rules alone must separate it
        let mut rules: Vec<Rule> = vec![[[95.0, 520.0], [300.0, 520.0]]]; // WHAT: the table's top. WHY: drawn above the header
        for (i, (sheet, title)) in [("S-001", "GENERAL NOTES"), ("S-101", "FOUNDATION PLAN"), ("S-201", "FRAMING PLAN")].iter().enumerate() { // WHAT: each row. WHY: three cells down each column
            let y = 500.0 - 12.0 * f64::from(u8::try_from(i).expect("three rows")); // WHAT: its baseline. WHY: 12 points a row
            runs.push(run(2 + 2 * i, sheet, 100.0, y, 6.0)); // WHAT: the sheet number. WHY: the first column
            runs.push(run(3 + 2 * i, title, 150.0, y, 6.0)); // WHAT: the title. WHY: the second column
            rules.push([[95.0, y + 9.0], [300.0, y + 9.0]]); // WHAT: the rule above the row. WHY: what separates the cells
        }
        rules.push([[145.0, 520.0], [145.0, 470.0]]); // WHAT: the rule between the columns. WHY: as drawn
        assert_eq!(paragraphs(&runs).len(), 2, "without the rules the columns run together"); // WHAT: the old reading. WHY: shows what the rules change
        let found = paragraphs_ruled(&runs, &rules); // WHAT: read with the rules. WHY: the fix
        assert_eq!(found.len(), 8, "{:?}", found.iter().map(Found::text).collect::<Vec<_>>()); // WHAT: one paragraph a cell. WHY: a cell is what somebody means to change
        assert!(found.iter().any(|f| f.text() == "FOUNDATION PLAN")); // WHAT: a cell on its own. WHY: the same
    }

    #[test]
    fn the_editor_opens_with_the_sheets_own_line_breaks() { // WHAT: hand-broken lines kept. WHY: reflowing moved words nobody touched
        let found = paragraphs(&[run(0, "VERIFY ALL", 100.0, 500.0, 10.0), run(1, "DIMENSIONS IN FIELD", 100.0, 488.0, 10.0)]).remove(0); // WHAT: a note broken by hand, its first line short. WHY: CAD notes are broken where the drafter chose
        assert_eq!(Rewrite::of(&found).text, "VERIFY ALL\nDIMENSIONS IN FIELD"); // WHAT: the sheet's lines, one to a row. WHY: reflowing by width moved words between lines nobody touched
        let measure = |s: &str| f64::from(u32::try_from(s.chars().count()).unwrap_or(u32::MAX)) * 5.0; // WHAT: five points a letter. WHY: a simple font for the sum
        assert_eq!(wrap(&Rewrite::of(&found).text, found.width, &measure), vec!["VERIFY ALL", "DIMENSIONS IN FIELD"]); // WHAT: written back as it was. WHY: an unchanged note is set back line for line
    }

    #[test]
    fn a_piece_whose_place_or_way_is_not_a_number_is_left_out() { // WHAT: pieces with NaN or endless numbers are skipped. WHY: each NaN way became its own direction, a crawl on a hostile sheet (review, 2026-11-30)
        let mut sideways = run(1, "BROKEN WAY", 100.0, 480.0, 6.0); // WHAT: a piece pointing nowhere. WHY: the trap
        sideways.along = [f64::NAN, 0.0]; // WHAT: a way that isn't a number. WHY: as a hostile matrix gave
        let mut far = run(2, "BROKEN PLACE", f64::INFINITY, 460.0, 6.0); // WHAT: a piece at no real place. WHY: the same
        far.advance = f64::INFINITY; // WHAT: an endless run. WHY: the same
        let runs = vec![run(0, "GENERAL NOTES", 100.0, 500.0, 6.0), sideways, far]; // WHAT: one good piece and two broken ones. WHY: only the good one is read
        let found = paragraphs_ruled(&runs, &[]); // WHAT: read. WHY: the guard
        assert_eq!(found.len(), 1, "a broken piece became a paragraph of its own"); // WHAT: one paragraph. WHY: the guard
        assert_eq!(found[0].lines, vec!["GENERAL NOTES".to_string()]); // WHAT: the good piece's. WHY: nothing broken mixed in
    }

    #[test]
    fn a_column_rule_keeps_two_close_cells_apart() { // WHAT: column rules split a line. WHY: close cells on one baseline read as one line
        let runs = vec![run(0, "S-001", 100.0, 500.0, 6.0), run(1, "GENERAL NOTES", 118.0, 500.0, 6.0)]; // WHAT: two cells three points apart on one baseline. WHY: close enough to read as one line
        assert_eq!(paragraphs(&runs).len(), 1, "without the rule they are one line"); // WHAT: the old reading. WHY: shows what the rule changes
        let rule: Vec<Rule> = vec![[[116.5, 495.0], [116.5, 510.0]]]; // WHAT: the column's rule between them. WHY: as a schedule draws it
        assert_eq!(paragraphs_ruled(&runs, &rule).len(), 2, "a column rule between two cells didn't keep them apart"); // WHAT: two cells. WHY: the guard
    }

    #[test]
    fn a_bold_heading_is_not_part_of_the_notes_under_it() { // WHAT: a font change splits paragraphs. WHY: a heading must not reflow with its notes
        let mut heading = run(0, "GENERAL NOTES", 100.0, 512.0, 10.0); // WHAT: a heading. WHY: bold, close above its notes
        heading.bold = true; // WHAT: bold. WHY: the difference that separates it
        heading.font = "Helvetica-Bold".into(); // WHAT: its font. WHY: the same
        let runs = vec![heading, run(1, "1. ALL STEEL SHALL BE A992.", 100.0, 500.0, 10.0), run(2, "2. ALL BOLTS A325.", 100.0, 488.0, 10.0)]; // WHAT: the heading and two notes. WHY: at one spacing
        let found = paragraphs(&runs); // WHAT: read. WHY: checked
        assert!(found.iter().any(|f| f.text() == "GENERAL NOTES"), "{:?}", found.iter().map(Found::text).collect::<Vec<_>>()); // WHAT: the heading alone. WHY: a change to a note must never reflow its heading
    }

    #[test]
    fn two_columns_on_one_baseline_stay_apart() {
        let runs = vec![run(0, "DRAWN BY", 100.0, 100.0, 8.0), run(1, "CHECKED BY", 300.0, 100.0, 8.0)];
        assert_eq!(paragraphs(&runs).len(), 2);
    }

    #[test]
    fn centred_lines_are_read_as_centred() {
        let runs = vec![
            run(0, "SECOND FLOOR", 200.0, 300.0, 12.0),
            run(1, "FRAMING PLAN AND DETAILS", 170.0, 285.0, 12.0),
        ];
        let found = paragraphs(&runs);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].align, Align::Centre);
    }

    #[test]
    fn text_running_up_the_sheet_is_read_along_its_own_direction() {
        // A note turned a quarter turn: it runs up the page, and its lines
        // stack to the right.
        let mut a = run(0, "VERIFY IN FIELD", 100.0, 100.0, 10.0);
        let mut b = run(1, "BEFORE FABRICATION", 112.0, 100.0, 10.0);
        a.along = [0.0, 1.0];
        b.along = [0.0, 1.0];
        let found = paragraphs(&[a, b]);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].text(), "VERIFY IN FIELD BEFORE FABRICATION");
        // The first line's start is where it was.
        let start = found[0].to_page(found[0].left, found[0].top);
        assert!((start[0] - 100.0).abs() < 1e-9 && (start[1] - 100.0).abs() < 1e-9, "{start:?}");
        assert!(found[0].holds([105.0, 120.0]));
        assert!(!found[0].holds([300.0, 300.0]));
    }

    #[test]
    fn a_word_broken_over_two_lines_comes_back_whole() {
        let runs = vec![run(0, "ANCHOR RODS SHALL BE GAL-", 100.0, 200.0, 10.0), run(1, "vanized", 100.0, 188.0, 10.0)];
        assert_eq!(paragraphs(&runs)[0].text(), "ANCHOR RODS SHALL BE GALvanized");
    }

    #[test]
    fn words_wrap_to_the_width_and_keep_typed_breaks() {
        let measure = |s: &str| s.chars().count() as f64;
        assert_eq!(wrap("one two three four", 9.0, &measure), vec!["one two", "three", "four"]);
        assert_eq!(wrap("a b\nc", 20.0, &measure), vec!["a b", "c"]);
        assert_eq!(wrap("enormousword x", 4.0, &measure), vec!["enormousword", "x"]);
        assert_eq!(wrap("done\n", 20.0, &measure), vec!["done"]);
    }

    #[test]
    fn new_lines_start_where_the_old_ones_did() {
        let found = paragraphs(&[run(0, "ONE", 100.0, 500.0, 10.0), run(1, "TWO", 100.0, 488.0, 10.0)]).remove(0);
        let at = origins(&found, &[20.0, 30.0, 25.0], Align::Left, found.width, found.spacing);
        assert_eq!(at, vec![[100.0, 500.0], [100.0, 488.0], [100.0, 476.0]]);
        let right = origins(&found, &[10.0], Align::Right, 40.0, 12.0);
        assert_eq!(right, vec![[130.0, 500.0]]);
    }

    #[test]
    fn a_cut_down_font_can_only_set_what_it_had() {
        assert!(is_subset("ABCDEF+ArialMT"));
        assert!(!is_subset("ArialMT"));
        let had: std::collections::HashSet<char> = "BEAM 12".chars().collect();
        assert!(can_set("BEAM 21", &had));
        assert!(!can_set("BEAMS", &had));
    }

    #[test]
    fn a_file_font_is_matched_to_the_standard_family_nearest_it() {
        assert_eq!(Family::nearest("ABCDEF+TimesNewRomanPSMT"), Family::Serif);
        assert_eq!(Family::nearest("CourierNewPS-BoldMT"), Family::Mono);
        assert_eq!(Family::nearest("ArialMT"), Family::Sans);
        assert_eq!(Family::Serif.standard(true, false), "Times-Bold");
    }
}
