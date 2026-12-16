//! Transient, modal slide navigator. Closing it drops the text index.
use crate::ooxml::Entry;
use crate::{
    keysym_to_char, XK_BACKSPACE, XK_DOWN, XK_END, XK_ESCAPE, XK_HOME, XK_PAGE_DOWN, XK_PAGE_UP,
    XK_RETURN, XK_UP,
};

#[derive(Debug, PartialEq)]
pub enum Action {
    Stay,
    Close,
    Go(usize),
}

pub struct Navigator {
    entries: Vec<Entry>,
    results: Vec<usize>,
    query: String,
    current: usize,
    cursor: usize,
}

// One geometry for drawing, paging and hit testing, including during resize.
pub struct Layout {
    pub left: usize,
    pub width: usize,
    pub top: usize,
    pub row_h: usize,
    pub rows: usize,
}

impl Layout {
    pub fn new(w: usize, h: usize) -> Self {
        let width = w.saturating_sub(if w >= 480 { 72 } else { 16 }).min(820);
        let (top, row_h, footer) = if h >= 410 && w >= 400 {
            (135, 58, 52)
        } else if h >= 175 {
            (86, 36, 36)
        } else {
            (35, 29, 0)
        };
        let rows = (h.saturating_sub(top + footer) / row_h).max(1);
        Self {
            left: (w - width) / 2,
            width,
            top,
            row_h,
            rows,
        }
    }
}

impl Navigator {
    pub fn new(entries: Vec<Entry>, current: usize) -> Self {
        let results = (0..entries.len()).collect();
        Self {
            entries,
            results,
            query: String::new(),
            current,
            cursor: current,
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }
    pub fn count(&self) -> usize {
        self.results.len()
    }
    pub fn cursor(&self) -> usize {
        self.cursor
    }
    pub fn current(&self) -> usize {
        self.current
    }

    pub fn start(&self, layout: &Layout) -> usize {
        self.cursor
            .saturating_sub(layout.rows / 2)
            .min(self.count().saturating_sub(layout.rows))
    }

    pub fn matches(&self) -> impl Iterator<Item = (usize, &Entry)> {
        self.results
            .iter()
            .map(|&slide| (slide, &self.entries[slide]))
    }

    pub fn visible(&self, layout: &Layout) -> impl Iterator<Item = (usize, &Entry)> {
        self.matches().skip(self.start(layout)).take(layout.rows)
    }

    pub fn set_query(&mut self, query: &str) {
        self.query = query.to_owned();
        self.filter();
    }

    fn filter(&mut self) {
        let q = self.query.trim().to_lowercase();
        self.results.clear();
        if q.is_empty() {
            self.results.extend(0..self.entries.len());
            self.cursor = self.current;
            return;
        }
        self.cursor = 0;
        if q.bytes().all(|c| c.is_ascii_digit()) {
            if let Ok(n) = q.parse::<usize>() {
                if (1..=self.entries.len()).contains(&n) {
                    self.results.push(n - 1);
                }
            }
        } else {
            self.results.extend(
                self.entries
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| {
                        row.title.to_lowercase().contains(&q)
                            || row.detail.to_lowercase().contains(&q)
                    })
                    .map(|(i, _)| i),
            );
        }
    }

    fn go(&self, result: usize) -> Action {
        self.results
            .get(result)
            .copied()
            .map_or(Action::Stay, Action::Go)
    }

    fn step(&mut self, n: isize) {
        self.cursor = self
            .cursor
            .saturating_add_signed(n)
            .min(self.count().saturating_sub(1));
    }

    pub fn key(&mut self, sym: u32, ctrl: bool, rows: usize) -> Action {
        match sym {
            XK_ESCAPE => return Action::Close,
            XK_RETURN | 0xff8d => return self.go(self.cursor), // Return or keypad Enter
            XK_UP => self.step(-1),
            XK_DOWN => self.step(1),
            XK_PAGE_UP => self.step(-(rows as isize)),
            XK_PAGE_DOWN => self.step(rows as isize),
            XK_HOME => self.cursor = 0,
            XK_END => self.cursor = self.count().saturating_sub(1),
            XK_BACKSPACE => {
                if ctrl {
                    self.query.clear();
                } else {
                    self.query.pop();
                }
                self.filter();
            }
            _ if !ctrl && self.query.len() < 256 => {
                let ch = match sym {
                    0xffb0..=0xffb9 => char::from_digit(sym - 0xffb0, 10),
                    _ => keysym_to_char(sym),
                };
                if let Some(ch) = ch.filter(|c| !c.is_control()) {
                    self.query.push(ch);
                    self.filter();
                }
            }
            _ => {}
        }
        Action::Stay
    }

    pub fn mouse(&mut self, button: u8, x: i16, y: i16, layout: &Layout) -> Action {
        match button {
            4 => self.step(-1),
            5 => self.step(1),
            3 => return Action::Close,
            1 if x >= 0 && y >= 0 => {
                let (x, y) = (x as usize, y as usize);
                let right = layout.left + layout.width;
                if !(layout.left..right).contains(&x) {
                    return Action::Stay;
                }
                if layout.top >= 86 && x >= right.saturating_sub(80) && y < layout.top / 2 {
                    return Action::Close;
                }
                if y >= layout.top {
                    let row = (y - layout.top) / layout.row_h;
                    if row < layout.rows {
                        return self.go(self.start(layout) + row);
                    }
                }
            }
            _ => {}
        }
        Action::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn nav() -> Navigator {
        Navigator::new(
            (1..=21)
                .map(|i| Entry {
                    title: format!("Слайд {i}"),
                    detail: if i == 13 {
                        "Кассиопея".into()
                    } else {
                        String::new()
                    },
                })
                .collect(),
            11,
        )
    }
    fn type_in(nav: &mut Navigator, text: &str) {
        for c in text.chars() {
            assert_eq!(nav.key(0x0100_0000 + c as u32, false, 4), Action::Stay);
        }
    }

    #[test]
    fn exact_number_or_noop_never_jump_to_first_on_error() {
        for (text, expected) in [
            ("13", Action::Go(12)),
            ("0001", Action::Go(0)),
            ("0", Action::Stay),
            ("22", Action::Stay),
            ("9999999999999999999999", Action::Stay),
        ] {
            let mut n = nav();
            type_in(&mut n, text);
            assert_eq!(n.key(XK_RETURN, false, 4), expected);
        }
    }

    #[test]
    fn cyrillic_body_query_clear_and_close() {
        let mut n = nav();
        type_in(&mut n, "КАССИОПЕЯ");
        assert_eq!(n.key(XK_RETURN, false, 4), Action::Go(12));
        n.key(XK_BACKSPACE, false, 4);
        assert_eq!(n.query(), "КАССИОПЕ");
        n.key(XK_BACKSPACE, true, 4);
        assert_eq!(n.count(), 21);
        assert_eq!(n.cursor(), 11);
        assert_eq!(n.key(XK_ESCAPE, false, 4), Action::Close);
    }

    #[test]
    fn click_maps_to_actual_filtered_slide_after_resize() {
        let mut n = nav();
        type_in(&mut n, "сЛаЙд 1");
        n.key(XK_END, false, 3);
        for (w, h) in [(640, 320), (1200, 768), (240, 210), (64, 64)] {
            let l = Layout::new(w, h);
            let order: Vec<_> = n.visible(&l).map(|(i, _)| i).collect();
            assert_eq!(order.last(), Some(&18));
            for (j, slide) in order.iter().enumerate() {
                assert_eq!(
                    n.mouse(1, (w / 2) as i16, (l.top + j * l.row_h + 4) as i16, &l),
                    Action::Go(*slide)
                );
            }
        }
        n.key(XK_PAGE_UP, false, 3);
        assert_eq!(n.key(XK_RETURN, false, 3), Action::Go(15));
        n.key(XK_HOME, false, 3);
        n.key(XK_UP, false, 3);
        assert_eq!(n.key(XK_RETURN, false, 3), Action::Go(0));
    }
}
