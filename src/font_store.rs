use std::path::{Path, PathBuf};

use crate::ooxml::FontFamily;

/// Stores only 4 tiny PathBufs across the lifetime of the process (~200 bytes).
/// Actual fontdue::Font instances are created ONLY during slide rendering and dropped immediately!
#[derive(Debug, Default)]
pub struct FontPaths {
    pub sans: Option<PathBuf>,
    pub sans_bold: Option<PathBuf>,
    pub serif: Option<PathBuf>,
    pub serif_bold: Option<PathBuf>,
}

fn find_first_existing(candidates: &[&str]) -> Option<PathBuf> {
    for c in candidates {
        let p = Path::new(c);
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    None
}

fn scan_dir_for_ttf(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 || out.len() >= 128 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            scan_dir_for_ttf(&p, depth - 1, out);
        } else if p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.eq_ignore_ascii_case("ttf"))
            .unwrap_or(false)
        {
            out.push(p);
        }
    }
}

impl FontPaths {
    pub fn discover() -> Self {
        let mut fp = Self {
            sans: find_first_existing(&[
                "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/TTF/DejaVuSans.ttf",
                "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
                "/usr/share/fonts/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            ]),
            sans_bold: find_first_existing(&[
                "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
                "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
                "/usr/share/fonts/liberation/LiberationSans-Bold.ttf",
                "/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf",
                "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
            ]),
            serif: find_first_existing(&[
                "/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf",
                "/usr/share/fonts/truetype/liberation/LiberationSerif-Regular.ttf",
                "/usr/share/fonts/TTF/DejaVuSerif.ttf",
                "/usr/share/fonts/liberation/LiberationSerif-Regular.ttf",
                "/usr/share/fonts/dejavu/DejaVuSerif.ttf",
                "/usr/share/fonts/truetype/noto/NotoSerif-Regular.ttf",
            ]),
            serif_bold: find_first_existing(&[
                "/usr/share/fonts/truetype/dejavu/DejaVuSerif-Bold.ttf",
                "/usr/share/fonts/truetype/liberation/LiberationSerif-Bold.ttf",
                "/usr/share/fonts/TTF/DejaVuSerif-Bold.ttf",
                "/usr/share/fonts/liberation/LiberationSerif-Bold.ttf",
                "/usr/share/fonts/dejavu/DejaVuSerif-Bold.ttf",
            ]),
        };

        // Generic fallback scan if standard distro paths differ
        if fp.sans.is_none() || fp.serif.is_none() {
            let mut found = Vec::new();
            for root in ["/usr/share/fonts", "/usr/local/share/fonts"] {
                scan_dir_for_ttf(Path::new(root), 4, &mut found);
            }
            if fp.sans.is_none() {
                fp.sans = found
                    .iter()
                    .find(|p| {
                        let n = p.file_name().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
                        n.contains("sans") && !n.contains("bold") && !n.contains("italic") && !n.contains("mono")
                    })
                    .or_else(|| found.first())
                    .cloned();
            }
            if fp.serif.is_none() {
                fp.serif = found
                    .iter()
                    .find(|p| {
                        let n = p.file_name().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
                        n.contains("serif") && !n.contains("sans") && !n.contains("bold") && !n.contains("italic")
                    })
                    .cloned()
                    .or_else(|| fp.sans.clone());
            }
        }
        fp
    }
}

/// Ephemeral zero-bloat font cache (ab_glyph parses glyphs lazily on demand: ~350KB/font instead of 9MB!).
pub struct RenderFonts<'a> {
    paths: &'a FontPaths,
    slots: [Option<ab_glyph::FontVec>; 4], // 0: sans, 1: sans_bold, 2: serif, 3: serif_bold
}

impl<'a> RenderFonts<'a> {
    pub fn new(paths: &'a FontPaths) -> Self {
        Self {
            paths,
            slots: [None, None, None, None],
        }
    }

    pub fn get(&mut self, family: FontFamily, bold: bool) -> Option<&ab_glyph::FontVec> {
        let idx = match (family, bold) {
            (FontFamily::Sans, false) => 0,
            (FontFamily::Sans, true) => 1,
            (FontFamily::Serif, false) => 2,
            (FontFamily::Serif, true) => 3,
        };
        if self.slots[idx].is_none() {
            let candidate = match idx {
                0 => self.paths.sans.as_ref(),
                1 => self.paths.sans_bold.as_ref().or(self.paths.sans.as_ref()),
                2 => self.paths.serif.as_ref().or(self.paths.sans.as_ref()),
                _ => self
                    .paths
                    .serif_bold
                    .as_ref()
                    .or(self.paths.serif.as_ref())
                    .or(self.paths.sans_bold.as_ref())
                    .or(self.paths.sans.as_ref()),
            };
            if let Some(path) = candidate {
                if let Ok(bytes) = std::fs::read(path) {
                    if let Ok(font) = ab_glyph::FontVec::try_from_vec(bytes) {
                        self.slots[idx] = Some(font);
                    }
                }
            }
        }
        self.slots[idx].as_ref()
    }
}

/// Ultra-tiny fallback 5x7 glyph bitmap for completely empty Linux systems with 0 TTF files!
pub fn fallback_glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_uppercase().next().unwrap_or(ch) {
        'A' | 'А' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' | 'В' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' | 'С' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' | 'Е' | 'Ё' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' | 'Н' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        'K' | 'К' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' | 'М' => [0b10001, 0b11011, 0b10101, 0b10001, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' | 'О' | '0' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' | 'Р' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' | 'Т' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' | 'Х' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' | 'У' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' | 'З' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' | 'Б' => [0b01111, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
        'Г' => [0b11111, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000],
        'Д' => [0b00110, 0b01010, 0b01010, 0b01010, 0b01010, 0b11111, 0b10001],
        'Ж' => [0b10101, 0b10101, 0b01110, 0b00100, 0b01110, 0b10101, 0b10101],
        'И' | 'Й' => [0b10001, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b10001],
        'Л' => [0b00111, 0b01001, 0b01001, 0b01001, 0b01001, 0b01001, 0b10001],
        'П' => [0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001],
        'Ф' => [0b00100, 0b01110, 0b10101, 0b10101, 0b01110, 0b00100, 0b00100],
        'Ц' => [0b10010, 0b10010, 0b10010, 0b10010, 0b10010, 0b11111, 0b00001],
        'Ч' => [0b10001, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b00001],
        'Ш' | 'Щ' => [0b10101, 0b10101, 0b10101, 0b10101, 0b10101, 0b10101, 0b11111],
        'Ъ' | 'Ь' => [0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b11110],
        'Ы' => [0b10001, 0b10001, 0b11101, 0b10101, 0b10101, 0b10101, 0b11101],
        'Э' => [0b01110, 0b10001, 0b00001, 0b00111, 0b00001, 0b10001, 0b01110],
        'Ю' => [0b10010, 0b10101, 0b11101, 0b10101, 0b10101, 0b10101, 0b10010],
        'Я' => [0b01111, 0b10001, 0b10001, 0b01111, 0b00101, 0b01001, 0b10001],
        '↑' => [0b00100, 0b01110, 0b10101, 0b00100, 0b00100, 0b00100, 0b00100],
        '↓' => [0b00100, 0b00100, 0b00100, 0b00100, 0b10101, 0b01110, 0b00100],
        '←' => [0, 0b00100, 0b01000, 0b11111, 0b01000, 0b00100, 0],
        '→' => [0, 0b00100, 0b00010, 0b11111, 0b00010, 0b00100, 0],
        '+' => [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0],
        '·' => [0, 0, 0, 0b00100, 0, 0, 0],
        '…' => [0, 0, 0, 0, 0, 0, 0b10101],
        '.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        ',' => [0, 0, 0, 0, 0, 0b00100, 0b01000],
        ':' => [0, 0b00100, 0, 0, 0, 0b00100, 0],
        '-' | '–' | '—' => [0, 0, 0, 0b11111, 0, 0, 0],
        '/' => [0b00001, 0b00010, 0b00100, 0b00100, 0b01000, 0b10000, 0],
        '?' => [0b01110, 0b10001, 0b00010, 0b00100, 0b00100, 0, 0b00100],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100],
        ' ' => [0; 7],
        _ => [0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111],
    }
}


#[cfg(test)]
mod tests {
    use super::fallback_glyph_5x7;

    #[test]
    fn lowercase_russian_is_legible_without_installed_fonts() {
        assert_eq!(fallback_glyph_5x7('я'), fallback_glyph_5x7('Я'));
        assert_ne!(fallback_glyph_5x7('я'), fallback_glyph_5x7('о'));
    }
}
