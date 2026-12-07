use super::{Rect, Rgba, VectorCanvas};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontFace {
    Monospace,
    Sans,
}

impl VectorCanvas {
    /// Width of the longest line in physical pixels.
    pub fn text_width(text: &str, font: FontFace, height_px: f32) -> f32 {
        if !height_px.is_finite() || height_px <= 0.0 {
            return 0.0;
        }
        text.lines()
            .map(|line| {
                line.chars()
                    .map(|character| Metrics::new(character, font).advance)
                    .sum::<u32>()
            })
            .max()
            .unwrap_or(0) as f32
            * height_px
            / 7.0
    }

    /// Scale the built-in glyph outlines and snap both edges of each run to
    /// physical pixels at normal HUD sizes. Unsupported characters use '?'.
    pub fn text(
        &mut self,
        origin: [f32; 2],
        text: &str,
        font: FontFace,
        height_px: f32,
        color: Rgba,
    ) {
        if !height_px.is_finite() || height_px <= 0.0 {
            return;
        }
        let scale = height_px / 7.0;
        let edge = |coordinate: f32| {
            if scale >= 1.0 {
                coordinate.round()
            } else {
                coordinate
            }
        };
        for (line_index, line) in text.lines().enumerate() {
            let y = origin[1] + line_index as f32 * 9.0 * scale;
            let mut offset = 0;
            for character in line.chars() {
                let metrics = Metrics::new(character, font);
                for (row, bits) in metrics.rows.into_iter().enumerate() {
                    let top = edge(y + row as f32 * scale);
                    let bottom = edge(y + (row + 1) as f32 * scale);
                    let mut column = metrics.first;
                    while column <= metrics.last {
                        if bits & (16 >> column) == 0 {
                            column += 1;
                            continue;
                        }
                        let start = column;
                        while column <= metrics.last && bits & (16 >> column) != 0 {
                            column += 1;
                        }
                        let x = origin[0] + offset as f32 * scale;
                        let left = edge(x + (start - metrics.first) as f32 * scale);
                        let right = edge(x + (column - metrics.first) as f32 * scale);
                        if let Some(rect) = Rect::from_ltrb(left, top, right, bottom) {
                            self.fill_rect(rect, color);
                        }
                    }
                }
                offset += metrics.advance;
            }
        }
    }
}

struct Metrics {
    rows: [u8; 7],
    first: u32,
    last: u32,
    advance: u32,
}

impl Metrics {
    fn new(character: char, face: FontFace) -> Self {
        let rows = glyph(character);
        if face == FontFace::Monospace {
            return Self {
                rows,
                first: 0,
                last: 4,
                advance: 6,
            };
        }
        let coverage = rows.iter().fold(0, |total, row| total | row);
        if coverage == 0 {
            return Self {
                rows,
                first: 0,
                last: 0,
                advance: 3,
            };
        }
        let first = coverage.leading_zeros() - 3;
        let last = 4 - coverage.trailing_zeros();
        Self {
            rows,
            first,
            last,
            advance: last - first + 2,
        }
    }
}

fn glyph(character: char) -> [u8; 7] {
    match character {
        'A' => [14, 17, 17, 31, 17, 17, 17],
        'B' => [30, 17, 17, 30, 17, 17, 30],
        'C' => [14, 17, 16, 16, 16, 17, 14],
        'D' => [30, 17, 17, 17, 17, 17, 30],
        'E' => [31, 16, 16, 30, 16, 16, 31],
        'F' => [31, 16, 16, 30, 16, 16, 16],
        'G' => [14, 17, 16, 23, 17, 17, 15],
        'H' => [17, 17, 17, 31, 17, 17, 17],
        'I' => [14, 4, 4, 4, 4, 4, 14],
        'J' => [7, 2, 2, 2, 18, 18, 12],
        'K' => [17, 18, 20, 24, 20, 18, 17],
        'L' => [16, 16, 16, 16, 16, 16, 31],
        'M' => [17, 27, 21, 21, 17, 17, 17],
        'N' => [17, 25, 21, 19, 17, 17, 17],
        'O' => [14, 17, 17, 17, 17, 17, 14],
        'P' => [30, 17, 17, 30, 16, 16, 16],
        'Q' => [14, 17, 17, 17, 21, 18, 13],
        'R' => [30, 17, 17, 30, 20, 18, 17],
        'S' => [15, 16, 16, 14, 1, 1, 30],
        'T' => [31, 4, 4, 4, 4, 4, 4],
        'U' => [17, 17, 17, 17, 17, 17, 14],
        'V' => [17, 17, 17, 17, 17, 10, 4],
        'W' => [17, 17, 17, 21, 21, 27, 17],
        'X' => [17, 17, 10, 4, 10, 17, 17],
        'Y' => [17, 17, 10, 4, 4, 4, 4],
        'Z' => [31, 1, 2, 4, 8, 16, 31],
        'a' => [0, 0, 14, 1, 15, 17, 15],
        'b' => [16, 16, 30, 17, 17, 17, 30],
        'c' => [0, 0, 14, 16, 16, 16, 14],
        'd' => [1, 1, 15, 17, 17, 17, 15],
        'e' => [0, 0, 14, 17, 31, 16, 14],
        'f' => [6, 8, 8, 30, 8, 8, 8],
        'g' => [0, 0, 15, 17, 15, 1, 14],
        'h' => [16, 16, 30, 17, 17, 17, 17],
        'i' => [4, 0, 12, 4, 4, 4, 14],
        'j' => [2, 0, 6, 2, 2, 18, 12],
        'k' => [16, 16, 18, 20, 24, 20, 18],
        'l' => [12, 4, 4, 4, 4, 4, 14],
        'm' => [0, 0, 26, 21, 21, 17, 17],
        'n' => [0, 0, 30, 17, 17, 17, 17],
        'o' => [0, 0, 14, 17, 17, 17, 14],
        'p' => [0, 0, 30, 17, 30, 16, 16],
        'q' => [0, 0, 15, 17, 15, 1, 1],
        'r' => [0, 0, 22, 24, 16, 16, 16],
        's' => [0, 0, 15, 16, 14, 1, 30],
        't' => [8, 8, 30, 8, 8, 8, 6],
        'u' => [0, 0, 17, 17, 17, 17, 15],
        'v' => [0, 0, 17, 17, 17, 10, 4],
        'w' => [0, 0, 17, 17, 21, 21, 10],
        'x' => [0, 0, 17, 10, 4, 10, 17],
        'y' => [0, 0, 17, 17, 15, 1, 14],
        'z' => [0, 0, 31, 2, 4, 8, 31],
        '0' => [14, 17, 19, 21, 25, 17, 14],
        '1' => [4, 12, 4, 4, 4, 4, 14],
        '2' => [14, 17, 1, 2, 4, 8, 31],
        '3' => [30, 1, 1, 14, 1, 1, 30],
        '4' => [2, 6, 10, 18, 31, 2, 2],
        '5' => [31, 16, 16, 30, 1, 1, 30],
        '6' => [14, 16, 16, 30, 17, 17, 14],
        '7' => [31, 1, 2, 4, 8, 8, 8],
        '8' => [14, 17, 17, 14, 17, 17, 14],
        '9' => [14, 17, 17, 15, 1, 1, 14],
        ' ' => [0; 7],
        '!' => [4, 4, 4, 4, 4, 0, 4],
        '"' => [10, 10, 10, 0, 0, 0, 0],
        '#' => [10, 10, 31, 10, 31, 10, 10],
        '$' => [4, 15, 20, 14, 5, 30, 4],
        '%' => [24, 25, 2, 4, 8, 19, 3],
        '&' => [12, 18, 20, 8, 21, 18, 13],
        '\'' => [4, 4, 8, 0, 0, 0, 0],
        '(' => [2, 4, 8, 8, 8, 4, 2],
        ')' => [8, 4, 2, 2, 2, 4, 8],
        '*' => [0, 21, 14, 31, 14, 21, 0],
        '+' => [0, 4, 4, 31, 4, 4, 0],
        ',' => [0, 0, 0, 0, 0, 4, 8],
        '-' => [0, 0, 0, 31, 0, 0, 0],
        '.' => [0, 0, 0, 0, 0, 0, 4],
        '/' => [1, 2, 2, 4, 8, 8, 16],
        ':' => [0, 0, 4, 0, 0, 4, 0],
        ';' => [0, 0, 4, 0, 0, 4, 8],
        '<' => [1, 2, 4, 8, 4, 2, 1],
        '=' => [0, 0, 31, 0, 31, 0, 0],
        '>' => [16, 8, 4, 2, 4, 8, 16],
        '@' => [14, 17, 23, 21, 23, 16, 14],
        '[' => [14, 8, 8, 8, 8, 8, 14],
        '\\' => [16, 8, 8, 4, 2, 2, 1],
        ']' => [14, 2, 2, 2, 2, 2, 14],
        '^' => [4, 10, 17, 0, 0, 0, 0],
        '_' => [0, 0, 0, 0, 0, 0, 31],
        '`' => [8, 4, 0, 0, 0, 0, 0],
        '{' => [2, 4, 4, 8, 4, 4, 2],
        '|' => [4; 7],
        '}' => [8, 4, 4, 2, 4, 4, 8],
        '~' => [0, 0, 0, 13, 18, 0, 0],
        '°' => [12, 18, 18, 12, 0, 0, 0],
        '·' => [0, 0, 0, 4, 0, 0, 0],
        _ => [14, 17, 1, 2, 4, 0, 4],
    }
}
