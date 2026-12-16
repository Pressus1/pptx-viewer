//! Confirmation before abandoning any slide's unsaved changes.
use crate::XK_ESCAPE;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Request {
    Quit,
    Reload,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    Save,
    Discard,
    Cancel,
}

pub fn save_shortcut(sym: u32, ctrl: bool) -> bool {
    ctrl && matches!(sym, 0x0073 | 0x0053 | 0x06d9 | 0x06f9)
}

pub fn key(sym: u32, ctrl: bool) -> Option<Choice> {
    match sym {
        XK_ESCAPE => Some(Choice::Cancel),
        0x0064 | 0x0044 | 0x06d7 | 0x06f7 if !ctrl => Some(Choice::Discard),
        _ if save_shortcut(sym, ctrl) => Some(Choice::Save),
        _ => None,
    }
}

pub const ROWS: [(Choice, &str, &str); 3] = [
    (Choice::Save, "Ctrl+S", "Сохранить"),
    (Choice::Discard, "D", "Не сохранять"),
    (Choice::Cancel, "Esc", "Отмена"),
];

pub struct Dialog {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub row: f32,
}

impl Dialog {
    pub fn new(w: f32, h: f32) -> Self {
        let width = (w - 16.).min(428.);
        let height = (h - 16.).min(208.);
        let row = (height / 4.8).floor();
        Self {
            x: (w - width) / 2.,
            y: (h - height) / 2.,
            width,
            height,
            row,
        }
    }

    pub fn row_y(&self, i: usize) -> f32 {
        self.y + self.height - self.row * (ROWS.len() - i) as f32 - 7.
    }

    pub fn click(&self, x: i16, y: i16) -> Option<Choice> {
        if !(self.x + 10. ..self.x + self.width - 10.).contains(&f32::from(x)) {
            return None;
        }
        ROWS.iter().enumerate().find_map(|(i, (choice, _, _))| {
            let top = self.row_y(i);
            (top..top + self.row - 4.)
                .contains(&f32::from(y))
                .then_some(*choice)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_default_discard_from_repeated_quit_or_return() {
        assert_eq!(key('q' as u32, false), None);
        assert_eq!(key('r' as u32, false), None);
        assert_eq!(key(crate::XK_RETURN, false), None);
        assert_eq!(key(XK_ESCAPE, false), Some(Choice::Cancel));
        assert_eq!(key('s' as u32, true), Some(Choice::Save));
        assert_eq!(key('d' as u32, false), Some(Choice::Discard));
    }

    #[test]
    fn hit_testing_only_inside_visible_choices() {
        let dialog = Dialog::new(800., 450.);
        assert_eq!(dialog.click(0, 0), None);
        for (i, (choice, _, _)) in ROWS.iter().enumerate() {
            let y = dialog.row_y(i) as i16;
            assert_eq!(dialog.click(400, y + 8), Some(*choice));
            assert_eq!(dialog.click(400, y - 1), None);
        }
    }
}
