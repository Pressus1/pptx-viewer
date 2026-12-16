//! Window chrome is laid out once per frame, then painted in the same tiny
//! strips as the slides. Only the visible navigator rows become text spans.
use super::{
    draw_span, measure_text, Band, Color, FontFamily, FontPaths, OverlayOpts, PositionedSpan,
    RenderFonts,
};
use crate::confirm::{Dialog, Request, ROWS};
use crate::navigator::{Layout, Navigator};

const BASE: Color = [15, 23, 36, 255];
const PANEL: Color = [25, 37, 55, 255];
const RULE: Color = [48, 65, 87, 255];
const WHITE: Color = [244, 248, 255, 255];
const MUTED: Color = [169, 190, 211, 255];
const MINT: Color = [101, 225, 201, 255];
const ACTIVE: Color = [28, 67, 74, 255];

#[derive(Clone, Copy)]
struct Style(f32, bool, Color);
const BODY: Style = Style(17., false, WHITE);
const SMALL: Style = Style(15., false, MUTED);
const KEY: Style = Style(15., true, MINT);

impl Style {
    fn width(self, fonts: &mut RenderFonts<'_>, s: &str) -> f32 {
        measure_text(fonts, s, FontFamily::Sans, self.1, self.0, 0.)
    }

    fn fit(self, fonts: &mut RenderFonts<'_>, s: &str, width: f32, keep_end: bool) -> String {
        if width <= 0. {
            return String::new();
        }
        if self.width(fonts, s) <= width {
            return s.to_owned();
        }
        let max = width - self.width(fonts, "…");
        if max < 0. {
            return String::new();
        }
        let mut visible = String::new();
        if keep_end {
            for c in s.chars().rev() {
                visible.insert(0, c);
                if self.width(fonts, &visible) > max {
                    visible.remove(0);
                    break;
                }
            }
            visible.insert(0, '…');
        } else {
            for c in s.chars() {
                visible.push(c);
                if self.width(fonts, &visible) > max {
                    visible.pop();
                    break;
                }
            }
            visible.push('…');
        }
        visible
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Control {
    Search,
    Notes,
    Help,
}

fn controls(w: f32) -> &'static [(Control, &'static str, &'static str, f32)] {
    use Control::*;
    const ALL: &[(Control, &str, &str, f32)] = &[
        (Search, "G", "Поиск", 83.),
        (Notes, "N", "Заметки", 99.),
        (Help, "H", "Помощь", 97.),
    ];
    if w >= 450. {
        ALL
    } else if w >= 350. {
        &ALL[..2]
    } else if w >= 250. {
        &ALL[..1]
    } else {
        &[]
    }
}

pub fn control_at(w: u16, h: u16, x: i16, y: i16) -> Option<Control> {
    let top = (f32::from(h) - 50.).max(0.);
    if !(top..top + 38.).contains(&f32::from(y)) {
        return None;
    }
    let mut end = f32::from(w) - 18.;
    for &(control, _, _, width) in controls(f32::from(w)).iter().rev() {
        if (end - width..end).contains(&f32::from(x)) {
            return Some(control);
        }
        end -= width;
    }
    None
}

#[derive(Default)]
pub(super) struct Chrome {
    panels: Vec<([f32; 4], f32, Color)>,
    labels: Vec<PositionedSpan>,
}

impl Chrome {
    fn rect(&mut self, bounds: [f32; 4], radius: f32, color: Color) {
        self.panels.push((bounds, radius, color));
    }

    fn label(
        &mut self,
        fonts: &mut RenderFonts<'_>,
        s: &str,
        [x, y, width]: [f32; 3],
        style: Style,
    ) {
        let text = style.fit(fonts, s, width, false);
        self.labels.push(PositionedSpan {
            text,
            x,
            y_baseline: y,
            y_top: y - style.0,
            y_bottom: y + style.0 * 0.5,
            px_size: style.0,
            tracking_px: 0.,
            family: FontFamily::Sans,
            bold: style.1,
            underline: false,
            color: style.2,
        });
    }

    pub(super) fn paint(&self, band: &mut Band<'_>, fonts: &mut RenderFonts<'_>) {
        for &([x, y, w, h], radius, color) in &self.panels {
            if radius == 0. {
                band.fill_rect(x, y, w, h, color);
            } else {
                band.fill_round_rect(x, y, w, h, radius, color);
            }
        }
        for span in &self.labels {
            draw_span(band, span, fonts);
        }
    }

    fn search_label(
        &mut self,
        fonts: &mut RenderFonts<'_>,
        raw: &str,
        query: &str,
        bounds: [f32; 3],
        style: Style,
    ) {
        let text = snippet(raw, query);
        let fitted = style.fit(fonts, &text, bounds[2], false);
        if !query.is_empty() {
            let lower = fitted.to_lowercase();
            if let Some(start) = lower.find(query) {
                // Changing case can alter UTF-8 length. Never slice the source
                // using unchecked indices into its case-folded counterpart.
                if let Some((left, hit)) = fitted
                    .get(..start)
                    .zip(fitted.get(start..start + query.len()))
                {
                    if hit.to_lowercase() == query {
                        let x = bounds[0] + style.width(fonts, left) - 1.;
                        self.rect(
                            [
                                x,
                                bounds[1] - style.0 + 2.,
                                style.width(fonts, hit) + 2.,
                                style.0 + 1.,
                            ],
                            3.,
                            [126, 91, 28, 255],
                        );
                    }
                }
            }
        }
        self.label(fonts, &fitted, bounds, style);
    }

    fn navigator(
        &mut self,
        fonts: &mut RenderFonts<'_>,
        nav: &Navigator,
        title: &str,
        w: usize,
        h: usize,
    ) {
        let layout = Layout::new(w, h);
        let x = layout.left as f32;
        let width = layout.width as f32;
        let right = x + width;
        let top = layout.top as f32;
        let row_h = layout.row_h as f32;
        let large = layout.row_h >= 50;
        let short = layout.top < 80;

        if !short {
            let y = if large { 42. } else { 26. };
            self.label(
                fonts,
                "Слайды",
                [x, y, width - 86.],
                Style(if large { 28. } else { 20. }, true, WHITE),
            );
            if large && !title.is_empty() {
                self.label(fonts, title, [x + 135., y - 2., width - 235.], SMALL);
            }
            self.rect([right - 80., y - 20., 80., 28.], 7., PANEL);
            self.label(
                fonts,
                "Esc  Назад",
                [right - 74., y, 72.],
                Style(14., false, MUTED),
            );
        }

        let box_h = if large {
            48.
        } else if short {
            28.
        } else {
            36.
        };
        let box_y = top - box_h - if large { 20. } else { 5. };
        self.rect([x, box_y, width, box_h], 9., MINT);
        self.rect([x + 1., box_y + 1., width - 2., box_h - 2.], 8., PANEL);
        let base = box_y + box_h / 2. + 6.;
        let reserve = if width >= 250. { 96. } else { 0. };
        let field_w = width - reserve - 24.;
        if nav.query().is_empty() {
            self.label(
                fonts,
                if width > 370. {
                    "Номер слайда или текст"
                } else {
                    "Поиск"
                },
                [x + 14., base, field_w],
                Style(18., false, MUTED),
            );
        } else {
            let value = BODY.fit(fonts, nav.query(), field_w, true);
            let caret = BODY.width(fonts, &value);
            self.label(fonts, &value, [x + 14., base, field_w], BODY);
            self.rect([x + 16. + caret, base - 15., 1.5, 18.], 0., MINT);
        }
        if reserve > 0. {
            let count = if nav.count() == 0 {
                "0".into()
            } else {
                format!("{} / {}", nav.cursor() + 1, nav.count())
            };
            let size = KEY.width(fonts, &count).min(reserve);
            self.label(fonts, &count, [right - 14. - size, base - 1., reserve], KEY);
        }
        if nav.count() == 0 {
            self.label(
                fonts,
                "Ничего не найдено",
                [x + 10., top + 21., width - 16.],
                Style(18., true, WHITE),
            );
            if layout.rows > 1 {
                self.label(
                    fonts,
                    "Проверьте номер слайда или попробуйте другое слово.",
                    [x + 10., top + 47., width - 16.],
                    SMALL,
                );
            }
        }

        let start = nav.start(&layout);
        let mut query = nav.query().trim().to_lowercase();
        if query.bytes().all(|b| b.is_ascii_digit()) {
            query.clear();
        }
        for (i, (slide, row)) in nav.visible(&layout).enumerate() {
            let y = top + i as f32 * row_h;
            let selected = start + i == nav.cursor();
            let current = slide == nav.current();
            if selected {
                self.rect([x, y, width, row_h - 3.], 8., ACTIVE);
                self.rect([x, y + 6., 3., row_h - 15.], 1.5, MINT);
            } else if i > 0 {
                self.rect([x + 9., y - 2., width - 18., 1.], 0., RULE);
            }
            let mid = y + row_h / 2.;
            let badge = if width >= 340. { 54. } else { 39. };
            self.label(
                fonts,
                &format!("{:02}", slide + 1),
                [x + 12., mid + 4., badge - 10.],
                if selected { KEY } else { SMALL },
            );
            let body_x = x + badge;
            let body_w = width - badge - if current && width >= 340. { 108. } else { 12. };
            let subtitle = large && !row.detail.is_empty();
            self.search_label(
                fonts,
                &row.title,
                &query,
                [body_x, if subtitle { mid - 3. } else { mid + 4. }, body_w],
                Style(if large { 18. } else { 16. }, true, WHITE),
            );
            if subtitle {
                self.search_label(
                    fonts,
                    &row.detail,
                    &query,
                    [body_x, mid + 16., body_w],
                    SMALL,
                );
            }
            if current && width >= 340. {
                self.label(fonts, "Открыт", [right - 77., mid + 4., 69.], KEY);
            }
        }
        let rows_h = layout.rows as f32 * row_h;
        if nav.count() > layout.rows && w > 480 {
            let step = rows_h / nav.count() as f32;
            self.rect([right + 10., top, 3., rows_h], 0., RULE);
            self.rect(
                [
                    right + 10.,
                    top + step * start as f32,
                    3.,
                    step * layout.rows as f32,
                ],
                0.,
                MINT,
            );
        }
        if !short {
            let y = top + rows_h + if large { 26. } else { 21. };
            let hint = if width >= 540. {
                "↑ ↓   Выбор       Enter   Открыть       Ctrl+Backspace   Очистить поиск"
            } else {
                "↑ ↓   Выбор      Enter   Открыть"
            };
            self.label(fonts, hint, [x + 7., y, width - 12.], SMALL);
        }
    }
}

fn snippet(text: &str, query: &str) -> String {
    if !query.is_empty() {
        let lower = text.to_lowercase();
        if let Some(pos) = lower.find(query) {
            let skip = lower[..pos].chars().count().saturating_sub(14);
            if skip > 0 {
                return format!("…{}", text.chars().skip(skip).take(256).collect::<String>());
            }
        }
    }
    text.chars().take(256).collect()
}

pub fn render_navigator_banded(
    paths: &FontPaths,
    nav: &Navigator,
    title: &str,
    w: usize,
    h: usize,
    on_band: impl FnMut(u16, u16, &[u8]),
) {
    let mut fonts = RenderFonts::new(paths);
    let mut chrome = Chrome::default();
    chrome.navigator(&mut fonts, nav, title, w, h);
    super::render_bands(
        w,
        h,
        BASE,
        |mut band| chrome.paint(&mut band, &mut fonts),
        on_band,
    );
}

/// The same viewport is used by drawing, hit-testing and dragging.
pub fn stage_height(height: usize, notes: bool) -> usize {
    if !notes {
        return height;
    }
    let drawer = (height * 35 / 100).clamp(112, 320).min(height * 2 / 3);
    height - drawer
}

fn wrap_notes(fonts: &mut RenderFonts<'_>, text: &str, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if !line.is_empty() {
                let candidate = format!("{line} {word}");
                if BODY.width(fonts, &candidate) <= width {
                    line = candidate;
                    continue;
                }
                lines.push(std::mem::take(&mut line));
            }
            // Long URLs and unspaced text must not disappear past the right edge.
            for ch in word.chars() {
                line.push(ch);
                if line.len() > ch.len_utf8() && BODY.width(fonts, &line) > width {
                    line.pop();
                    lines.push(std::mem::take(&mut line));
                    line.push(ch);
                }
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines
}

impl Chrome {
    pub(super) fn slide(
        fonts: &mut RenderFonts<'_>,
        o: &OverlayOpts<'_>,
        w: usize,
        h: usize,
    ) -> (Self, usize) {
        let mut chrome = Self::default();
        let mut offset = 0;
        if let Some(action) = o.pending {
            chrome.confirmation(fonts, w as f32, h as f32, action);
            offset = o.notes_scroll;
        } else if o.show_help {
            chrome.help(fonts, w as f32, h as f32);
            offset = o.notes_scroll;
        } else {
            let stage = stage_height(h, o.show_notes);
            if o.show_notes {
                offset = chrome.notes(fonts, o, w as f32, stage as f32, (h - stage) as f32);
            }
            if o.edit_mode || o.status_msg.is_some() || (o.show_hud && !o.show_notes) {
                chrome.hud(fonts, o, w as f32, stage as f32);
            }
        }
        (chrome, offset)
    }

    fn notes(
        &mut self,
        fonts: &mut RenderFonts<'_>,
        o: &OverlayOpts<'_>,
        w: f32,
        top: f32,
        h: f32,
    ) -> usize {
        const ROW: f32 = 23.;
        let pad = if w > 380. { 24. } else { 8. };
        let width = (w - 2. * pad).min(960.);
        let x = (w - width) / 2.;
        let lines = wrap_notes(fonts, o.notes, width - 6.);
        let visible = (((h - 52.) / ROW).floor().max(1.)) as usize;
        let offset = o.notes_scroll.min(lines.len().saturating_sub(visible));

        self.rect([0., top, w, h], 0., BASE);
        self.rect([0., top, w, 2.], 0., RULE);
        self.rect(
            [
                0.,
                top,
                w * (o.slide_idx + 1) as f32 / o.total_slides as f32,
                2.,
            ],
            0.,
            MINT,
        );
        let header = format!(
            "Заметки   ·   {:02} / {:02}",
            o.slide_idx + 1,
            o.total_slides
        );
        self.label(
            fonts,
            &header,
            [x, top + 27., width.min(245.)],
            Style(17., true, MINT),
        );
        let more = lines.len() > visible;
        let controls = if more && width > 570. {
            format!(
                "{}–{} из {}     Shift + ↑ ↓   Прокрутка     N   Закрыть",
                offset + 1,
                offset + visible,
                lines.len()
            )
        } else if more {
            format!("{}–{} из {}", offset + 1, offset + visible, lines.len())
        } else {
            "N   Закрыть".into()
        };
        let buttons = SMALL.width(fonts, &controls);
        if width > buttons + 190. {
            self.label(
                fonts,
                &controls,
                [x + width - buttons, top + 27., buttons + 1.],
                SMALL,
            );
        }
        if more {
            let track = (h - 58.).max(1.);
            let scale = track / lines.len() as f32;
            self.rect([x + width - 2., top + 45., 3., track], 0., RULE);
            self.rect(
                [
                    x + width - 2.,
                    top + 45. + scale * offset as f32,
                    3.,
                    scale * visible as f32,
                ],
                0.,
                MINT,
            );
        }
        if lines.is_empty() {
            self.label(
                fonts,
                "У этого слайда нет заметок.",
                [x, top + 58., width],
                SMALL,
            );
        }
        for (i, line) in lines.iter().skip(offset).take(visible).enumerate() {
            self.label(
                fonts,
                line,
                [x, top + 58. + i as f32 * ROW, width - 6.],
                BODY,
            );
        }
        offset
    }

    fn hud(&mut self, fonts: &mut RenderFonts<'_>, o: &OverlayOpts<'_>, w: f32, h: f32) {
        let number = format!("{:02} / {:02}", o.slide_idx + 1, o.total_slides);
        let number_w = KEY.width(fonts, &number) + 1.;
        let buttons = if o.status_msg.is_none() && !o.edit_mode {
            controls(w)
        } else {
            &[]
        };
        let button_width = buttons.iter().map(|b| b.3).sum::<f32>();
        let max_width = w - 24.;
        let message = if let Some(msg) = o.status_msg {
            msg
        } else if o.editing_text {
            "Текст    Enter  Перенос     Esc  Готово"
        } else if o.edit_mode && w >= 680. {
            "Правка    Enter  Текст     Del  Удалить     Ctrl+S  Сохранить     E  Назад"
        } else if o.edit_mode {
            "Правка    Ctrl+S  Сохранить"
        } else {
            o.transition_label
                .filter(|tr| SMALL.width(fonts, tr) + button_width + number_w + 54. <= max_width)
                .unwrap_or("")
        };
        let extra = if message.is_empty() {
            28.
        } else {
            51. + SMALL.width(fonts, message)
        };
        let width = (number_w + extra + button_width).min(max_width);
        let x = w - width - 12.;
        let y = (h - 50.).max(0.);
        self.rect([x, y, width, 38.], 10., [14, 24, 38, 243]);
        self.label(
            fonts,
            &number,
            [x + 13., y + 23., number_w.min(width - 16.)],
            KEY,
        );
        if !message.is_empty() && width > number_w + button_width + 50. {
            self.rect([x + 24. + number_w, y + 10., 1., 18.], 0., RULE);
            self.label(
                fonts,
                message,
                [
                    x + 36. + number_w,
                    y + 23.,
                    width - 48. - number_w - button_width,
                ],
                SMALL,
            );
        }
        let mut end = w - 18.;
        for &(_, key, label, space) in buttons.iter().rev() {
            end -= space;
            self.rect([end + 4., y + 8., 21., 21.], 5., RULE);
            self.label(fonts, key, [end + 9., y + 23., 16.], KEY);
            self.label(fonts, label, [end + 31., y + 23., space - 33.], SMALL);
        }
        let progress = (width - 22.).max(1.);
        self.rect([x + 11., y + 35., progress, 2.], 0., RULE);
        self.rect(
            [
                x + 11.,
                y + 35.,
                progress * (o.slide_idx + 1) as f32 / o.total_slides as f32,
                2.,
            ],
            0.,
            MINT,
        );
    }

    fn confirmation(&mut self, fonts: &mut RenderFonts<'_>, w: f32, h: f32, action: Request) {
        let dialog = Dialog::new(w, h);
        let title = if action == Request::Quit {
            "Сохранить перед выходом?"
        } else {
            "Сохранить перед перезагрузкой?"
        };
        let x = dialog.x;
        let y = dialog.y;
        let width = dialog.width;
        self.rect([0., 0., w, h], 0., [4, 10, 20, 155]);
        self.rect([x, y, width, dialog.height], 12., BASE);
        self.label(
            fonts,
            title,
            [x + 20., dialog.row_y(0) - 22., width - 38.],
            Style(if width < 355. { 16. } else { 21. }, true, WHITE),
        );
        for (i, (_, key, label)) in ROWS.iter().enumerate() {
            let top = dialog.row_y(i);
            let baseline = top + dialog.row / 2. + 4.;
            self.rect(
                [x + 10., top, width - 20., dialog.row - 4.],
                7.,
                if i == 0 { ACTIVE } else { PANEL },
            );
            self.label(fonts, key, [x + 20., baseline, 62.], KEY);
            self.label(fonts, label, [x + 90., baseline, width - 111.], BODY);
        }
    }

    fn help(&mut self, fonts: &mut RenderFonts<'_>, w: f32, h: f32) {
        let commands = [
            ("G  /  Ctrl+F", "Поиск по тексту или номеру"),
            ("←  →  /  Пробел", "Листать слайды"),
            ("Home  /  End", "Первый / последний слайд"),
            ("F  /  F11", "Полноэкранный показ"),
            ("N", "Заметки докладчика"),
            ("Shift + ↑ ↓", "Прокрутить заметки"),
            ("I", "Скрыть / показать подсказки"),
            ("E", "Правка: перетащить объект"),
            ("Enter  /  Del", "Изменить текст / удалить"),
            ("Ctrl+S  /  W", "Сохранить правки"),
            ("R", "Перечитать файл"),
            ("H  /  Esc", "Закрыть справку"),
            ("Q", "Выйти из просмотра"),
        ];
        let width = (w - 24.).min(490.);
        let step = ((h - 84.) / commands.len() as f32).clamp(18., 30.);
        let height = (h - 16.).min(66. + step * commands.len() as f32);
        let x = (w - width) / 2.;
        let y = (h - height) / 2.;
        let indent = (width * 0.36).min(175.);
        let pad = if width < 350. { 9. } else { 22. };
        self.rect([0., 0., w, h], 0., [4, 10, 20, 140]);
        self.rect([x, y, width, height], 12., BASE);
        self.label(
            fonts,
            "Управление",
            [x + pad, y + 32., width - pad * 2.],
            Style(22., true, WHITE),
        );
        self.rect([x + pad, y + 46., width - pad * 2., 1.], 0., RULE);
        for (i, (key, what)) in commands.iter().enumerate() {
            let baseline = y + 46. + step * (i + 1) as f32;
            if baseline > y + height - 5. {
                break;
            }
            self.label(fonts, key, [x + pad, baseline, indent - pad - 4.], KEY);
            self.label(
                fonts,
                what,
                [x + indent, baseline, width - indent - pad],
                Style(15., false, WHITE),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn word_wrap_preserves_unicode_and_splits_long_words() {
        let paths = FontPaths::default();
        let mut fonts = RenderFonts::new(&paths);
        let text = "Карта неба\nПротяжённоесловобезпробелов";
        let lines = wrap_notes(&mut fonts, text, 76.);
        assert!(lines.iter().all(|l| BODY.width(&mut fonts, l) <= 76.));
        assert_eq!(
            lines.join("").replace(' ', ""),
            "КартанебаПротяжённоесловобезпробелов"
        );
    }

    #[test]
    fn buttons_match_rendered_geometry() {
        assert_eq!(control_at(1216, 684, 956, 650), Some(Control::Search));
        assert_eq!(control_at(1216, 684, 1050, 650), Some(Control::Notes));
        assert_eq!(control_at(1216, 684, 1160, 650), Some(Control::Help));
        assert_eq!(control_at(1216, 684, 1160, 40), None);
        assert_eq!(control_at(290, 240, 221, 215), Some(Control::Search));
    }

    #[test]
    fn shrink_only_when_notes_open() {
        for h in [64, 144, 480, 1080, 2160] {
            assert_eq!(stage_height(h, false), h);
            assert!((1..h).contains(&stage_height(h, true)));
        }
    }
}
