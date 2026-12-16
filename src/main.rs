mod canvas;
mod confirm;
mod font_store;
mod navigator;
mod ooxml;

use std::collections::HashMap;
use std::path::PathBuf;
use std::process;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use canvas::{
    dump_slide_ppm, render_navigator_banded, render_slide_banded, slide_viewport,
    control_at, stage_height, Control, OverlayOpts,
};
use confirm::{Choice, Dialog, Request};
use font_store::FontPaths;
use navigator::{Action, Layout, Navigator};
use ooxml::{DeckIndex, SlideEdits, SlideScene};

// Standard X11 keysyms (zero libxkbcommon dependency!)
const XK_BACKSPACE: u32 = 0xff08;
const XK_RETURN: u32 = 0xff0d;
const XK_ESCAPE: u32 = 0xff1b;
const XK_DELETE: u32 = 0xffff;
const XK_HOME: u32 = 0xff50;
const XK_LEFT: u32 = 0xff51;
const XK_UP: u32 = 0xff52;
const XK_RIGHT: u32 = 0xff53;
const XK_DOWN: u32 = 0xff54;
const XK_PAGE_UP: u32 = 0xff55;
const XK_PAGE_DOWN: u32 = 0xff56;
const XK_END: u32 = 0xff57;
const XK_F11: u32 = 0xffc8;
const XK_SPACE: u32 = 0x0020;

fn mapped_symbol(row: &[u32], state: KeyButMask) -> u32 {
    // Core X11 can report the second layout as Mode_switch (Mod5) rather
    // than an XKB group. Never let a missing column read the next keycode.
    let xkb_group = ((u16::from(state) >> 13) & 3) as usize;
    let group = xkb_group.max(usize::from(state.contains(KeyButMask::MOD5)));
    let get = |i| row.get(i).copied().filter(|&s| s != 0);
    let base = get(group * 2).or_else(|| get(0)).unwrap_or(0);
    let shifted = get(group * 2 + 1).or_else(|| get(1)).unwrap_or(base);
    let shift = state.contains(KeyButMask::SHIFT);
    let caps = state.contains(KeyButMask::LOCK)
        && keysym_to_char(base).is_some_and(char::is_alphabetic);
    let keypad = (0xffb0..=0xffb9).contains(&shifted) && state.contains(KeyButMask::MOD2);
    if shift ^ caps ^ keypad { shifted } else { base }
}

fn keysym_to_char(sym: u32) -> Option<char> {
    if (0x0020..=0x007e).contains(&sym) {
        return char::from_u32(sym);
    }
    if (0x0100_0000..=0x0110_ffff).contains(&sym) {
        return char::from_u32(sym - 0x0100_0000);
    }
    // Standard X11 Cyrillic keysyms (KOI8-R order in X11 keysymdef.h)
    match sym {
        0x06a3 => Some('ё'),
        0x06b3 => Some('Ё'),
        0x06c0 => Some('ю'),
        0x06c1 => Some('а'),
        0x06c2 => Some('б'),
        0x06c3 => Some('ц'),
        0x06c4 => Some('д'),
        0x06c5 => Some('е'),
        0x06c6 => Some('ф'),
        0x06c7 => Some('г'),
        0x06c8 => Some('х'),
        0x06c9 => Some('и'),
        0x06ca => Some('й'),
        0x06cb => Some('к'),
        0x06cc => Some('л'),
        0x06cd => Some('м'),
        0x06ce => Some('н'),
        0x06cf => Some('о'),
        0x06d0 => Some('п'),
        0x06d1 => Some('я'),
        0x06d2 => Some('р'),
        0x06d3 => Some('с'),
        0x06d4 => Some('т'),
        0x06d5 => Some('у'),
        0x06d6 => Some('ж'),
        0x06d7 => Some('в'),
        0x06d8 => Some('ь'),
        0x06d9 => Some('ы'),
        0x06da => Some('з'),
        0x06db => Some('ш'),
        0x06dc => Some('э'),
        0x06dd => Some('щ'),
        0x06de => Some('ч'),
        0x06df => Some('ъ'),
        0x06e0 => Some('Ю'),
        0x06e1 => Some('А'),
        0x06e2 => Some('Б'),
        0x06e3 => Some('Ц'),
        0x06e4 => Some('Д'),
        0x06e5 => Some('Е'),
        0x06e6 => Some('Ф'),
        0x06e7 => Some('Г'),
        0x06e8 => Some('Х'),
        0x06e9 => Some('И'),
        0x06ea => Some('Й'),
        0x06eb => Some('К'),
        0x06ec => Some('Л'),
        0x06ed => Some('М'),
        0x06ee => Some('Н'),
        0x06ef => Some('О'),
        0x06f0 => Some('П'),
        0x06f1 => Some('Я'),
        0x06f2 => Some('Р'),
        0x06f3 => Some('С'),
        0x06f4 => Some('Т'),
        0x06f5 => Some('У'),
        0x06f6 => Some('Ж'),
        0x06f7 => Some('В'),
        0x06f8 => Some('Ь'),
        0x06f9 => Some('Ы'),
        0x06fa => Some('З'),
        0x06fb => Some('Ш'),
        0x06fc => Some('Э'),
        0x06fd => Some('Щ'),
        0x06fe => Some('Ч'),
        0x06ff => Some('Ъ'),
        _ => None,
    }
}

fn print_usage() {
    eprintln!("pptx-viewer — ультралёгкий автономный просмотрщик и мини-редактор .pptx (Pure Rust, 0 зависимостей)");
    eprintln!("Использование:");
    eprintln!("  pptx-viewer <file.pptx>");
    eprintln!("  pptx-viewer <file.pptx> --outline");
    eprintln!("  pptx-viewer <file.pptx> --find <текст или номер>");
    eprintln!("  pptx-viewer <file.pptx> --dump-ppm <slide_1based> <out.ppm>");
    eprintln!("G / Ctrl+F: поиск по тексту или номеру · N: заметки · H: помощь");
}

fn run_headless(deck: &DeckIndex, args: &[String]) -> Result<(), String> {
    match args[0].as_str() {
        "--dump-ppm" if args.len() == 3 => {
            let slide = args[1].parse::<usize>().ok()
                .filter(|n| (1..=deck.slide_paths.len()).contains(n))
                .ok_or_else(|| format!("Номер слайда должен быть от 1 до {}", deck.slide_paths.len()))?;
            dump_slide_ppm(deck, slide - 1, &FontPaths::discover(), 1280, 720, args[2].as_ref())
        }
        "--outline" if args.len() == 1 => print_outline(deck, ""),
        "--find" if args.len() == 2 && !args[1].trim().is_empty() => print_outline(deck, &args[1]),
        _ => {
            print_usage();
            Err("Проверьте параметры запуска".into())
        }
    }
}

fn print_outline(deck: &DeckIndex, query: &str) -> Result<(), String> {
    use std::io::Write;
    let mut navigator = Navigator::new(deck.outline(&HashMap::new())?, 0);
    navigator.set_query(query);
    if navigator.count() == 0 {
        return Err("Ничего не найдено".into());
    }
    let mut out = std::io::stdout().lock();
    for (slide, row) in navigator.matches() {
        writeln!(out, "{}\t{}", slide + 1, row.title).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn toggle_fullscreen(
    conn: &RustConnection,
    win: Window,
    root: Window,
    wm_state: Atom,
    wm_fullscreen: Atom,
    enable: bool,
) {
    let ev = ClientMessageEvent::new(
        32,
        win,
        wm_state,
        [if enable { 1 } else { 0 }, wm_fullscreen, 0, 1, 0],
    );
    let _ = conn.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        ev,
    );
    let _ = conn.flush();
}

struct HitBox {
    id: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    is_text: bool,
    plain_text: Option<String>,
}

#[derive(Default)]
struct ViewState {
    show_hud: bool,
    show_notes: bool,
    show_help: bool,
    notes_scroll: usize,
    navigator: Option<Navigator>,
    pending: Option<Request>,
}

impl ViewState {
    fn search(
        &mut self,
        deck: &DeckIndex,
        edits: &HashMap<usize, SlideEdits>,
        current: usize,
    ) -> Option<String> {
        self.show_help = false;
        match deck.outline(edits) {
            Ok(rows) => {
                self.navigator = Some(Navigator::new(rows, current));
                None
            }
            Err(err) => Some(format!("Ошибка поиска: {err}")),
        }
    }
}

fn render_to_pixmap(
    conn: &RustConnection,
    pixmap: Pixmap,
    gc: Gcontext,
    depth: u8,
    deck: &DeckIndex,
    font_paths: &FontPaths,
    edits: Option<&SlideEdits>,
    slide_idx: usize,
    win_w: u16,
    win_h: u16,
    view: &mut ViewState,
    edit_mode: bool,
    editing_text: bool,
    selected_id: Option<&str>,
    status_msg: Option<&str>,
) -> Vec<HitBox> {
    let put = |y0, bh, bgrx: &[u8]| {
        let _ = conn.put_image(
            ImageFormat::Z_PIXMAP, pixmap, gc, win_w, bh, 0, y0 as i16, 0, depth, bgrx,
        );
    };
    if let Some(nav) = &view.navigator {
        render_navigator_banded(font_paths, nav, &deck.title, win_w as usize, win_h as usize, put);
        return Vec::new();
    }
    // On a missing/broken part, replace the previous pixmap rather than leaving
    // an old slide (or the navigator) on screen as if it were the chosen slide.
    let mut load_error = None;
    let mut scene = deck.load_slide(slide_idx, view.show_notes).unwrap_or_else(|err| {
        load_error = Some(format!("Ошибка чтения слайда: {err}"));
        SlideScene {
            bg_color: [25, 37, 55],
            elements: Vec::new(),
            transition_label: None,
            notes: String::new(),
        }
    });
    if let Some(ed) = edits {
        scene.apply_edits(ed);
    }

    // Only collect tiny hitboxes while in Edit Mode; in View Mode return empty Vec (0 bytes!)
    let hitboxes = if edit_mode {
        scene
            .elements
            .iter()
            .filter(|e| !e.id().is_empty())
            .map(|e| {
                let (x, y, w, h) = e.rect();
                let pt = e.plain_text();
                HitBox {
                    id: e.id().to_string(),
                    x,
                    y,
                    w,
                    h,
                    is_text: pt.is_some(),
                    plain_text: pt,
                }
            })
            .collect()
    } else {
        Vec::new()
    };

    // Append visual caret '|' to selected text box while typing inline
    if edit_mode && editing_text {
        if let Some(sel) = selected_id {
            if let Some(el) = scene.elements.iter_mut().find(|e| e.id() == sel) {
                if let Some(mut txt) = el.plain_text() {
                    txt.push('|');
                    el.set_plain_text(&txt);
                }
            }
        }
    }

    let overlay = OverlayOpts {
        slide_idx,
        total_slides: deck.slide_paths.len(),
        show_hud: view.show_hud,
        show_notes: view.show_notes,
        show_help: view.show_help,
        notes_scroll: view.notes_scroll,
        pending: view.pending,
        edit_mode,
        editing_text,
        selected_id,
        status_msg: load_error.as_deref().or(status_msg),
        transition_label: scene.transition_label.as_deref(),
        notes: &scene.notes,
    };
    view.notes_scroll = render_slide_banded(
        deck,
        &scene,
        font_paths,
        win_w as usize,
        win_h as usize,
        &overlay,
        put,
    );
    hitboxes
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 || args[1] == "-h" || args[1] == "--help" {
        print_usage();
        process::exit(if args.len() < 2 { 1 } else { 0 });
    }

    let path = PathBuf::from(&args[1]);
    let mut deck = match DeckIndex::open(&path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("Ошибка: {e}");
            process::exit(1);
        }
    };
    if args.len() > 2 {
        if let Err(e) = run_headless(&deck, &args[2..]) {
            eprintln!("Ошибка: {e}");
            process::exit(1);
        }
        return;
    }
    let font_paths = FontPaths::discover();

    let (conn, screen_num) = match RustConnection::connect(None) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Не удалось подключиться к X11 ($DISPLAY): {e}");
            process::exit(1);
        }
    };

    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let depth = screen.root_depth;

    let mut win_w: u16 = 1280.min(screen.width_in_pixels.saturating_sub(64).max(640));
    let mut win_h: u16 = ((win_w as f32) * deck.slide_h_emu / deck.slide_w_emu)
        .round()
        .clamp(360.0, screen.height_in_pixels.saturating_sub(80).max(360) as f32) as u16;

    let win = conn.generate_id().unwrap();
    let gc = conn.generate_id().unwrap();

    conn.create_window(
        depth,
        win,
        root,
        0,
        0,
        win_w,
        win_h,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixel(screen.black_pixel)
            .event_mask(
                EventMask::EXPOSURE
                    | EventMask::KEY_PRESS
                    | EventMask::BUTTON_PRESS
                    | EventMask::BUTTON_RELEASE
                    | EventMask::BUTTON1_MOTION
                    | EventMask::STRUCTURE_NOTIFY,
            ),
    )
    .unwrap();

    conn.create_gc(gc, win, &CreateGCAux::new().graphics_exposures(0))
        .unwrap();

    let wm_protocols = conn.intern_atom(false, b"WM_PROTOCOLS").unwrap().reply().unwrap().atom;
    let wm_delete = conn.intern_atom(false, b"WM_DELETE_WINDOW").unwrap().reply().unwrap().atom;
    let wm_state = conn.intern_atom(false, b"_NET_WM_STATE").unwrap().reply().unwrap().atom;
    let wm_fullscreen = conn
        .intern_atom(false, b"_NET_WM_STATE_FULLSCREEN")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    let net_wm_name = conn.intern_atom(false, b"_NET_WM_NAME").unwrap().reply().unwrap().atom;
    let utf8_string = conn.intern_atom(false, b"UTF8_STRING").unwrap().reply().unwrap().atom;

    let title = if !deck.title.is_empty() {
        format!("{} — pptx-viewer", deck.title)
    } else {
        format!(
            "{} — pptx-viewer",
            path.file_name().and_then(|s| s.to_str()).unwrap_or("PPTX")
        )
    };
    let _ = conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, title.as_bytes());
    let _ = conn.change_property8(PropMode::REPLACE, win, net_wm_name, utf8_string, title.as_bytes());
    let _ = conn.change_property32(PropMode::REPLACE, win, wm_protocols, AtomEnum::ATOM, &[wm_delete]);

    let min_kc = conn.setup().min_keycode;
    let max_kc = conn.setup().max_keycode;
    let read_mapping = || {
        conn.get_keyboard_mapping(min_kc, max_kc - min_kc + 1)
            .ok()?.reply().ok()
    };
    let Some(mut kmap) = read_mapping() else {
        eprintln!("Не удалось прочитать раскладку клавиатуры X11");
        process::exit(1);
    };

    let mut pixmap = conn.generate_id().unwrap();
    conn.create_pixmap(depth, pixmap, win, win_w, win_h).unwrap();

    let mut slide_idx: usize = 0;
    let mut fullscreen = false;
    let mut view = ViewState { show_hud: true, ..ViewState::default() };

    // Minimal Edit Mode state (no font/style bloat — strictly move, delete, plain text, save!)
    let mut edit_mode = false;
    let mut editing_text = false;
    let mut selected_id: Option<String> = None;
    let mut drag_state: Option<(String, f32, f32, f32, f32)> = None; // (id, start_mx, start_my, orig_x, orig_y)
    let mut all_edits: HashMap<usize, SlideEdits> = HashMap::new();
    let mut status_msg: Option<String> = None;

    let mut hitboxes = render_to_pixmap(
        &conn,
        pixmap,
        gc,
        depth,
        &deck,
        &font_paths,
        all_edits.get(&slide_idx),
        slide_idx,
        win_w,
        win_h,
        &mut view,
        edit_mode,
        editing_text,
        selected_id.as_deref(),
        status_msg.as_deref(),
    );
    conn.map_window(win).unwrap();
    conn.copy_area(pixmap, win, gc, 0, 0, 0, 0, win_w, win_h).unwrap();
    conn.flush().unwrap();

    loop {
        let Ok(ev) = conn.wait_for_event() else {
            break;
        };
        let mut need_rerender = false;
        let mut need_resize = false;
        let previous = slide_idx;
        let stage = stage_height(win_h as usize, view.show_notes);
        let mut navigation = None;
        let mut request = None;
        let mut choice = None;
        let mut save = false;

        match ev {
            Event::MappingNotify(e) if e.request == Mapping::KEYBOARD => {
                if let Some(new_map) = read_mapping() {
                    kmap = new_map;
                }
            }
            Event::Expose(e) => {
                let _ = conn.copy_area(pixmap, win, gc, e.x as i16, e.y as i16, e.x as i16, e.y as i16, e.width, e.height);
                let _ = conn.flush();
            }
            Event::ConfigureNotify(e) => {
                if e.width != win_w || e.height != win_h {
                    win_w = e.width.max(64);
                    win_h = e.height.max(64);
                    need_resize = true;
                    need_rerender = true;
                }
            }
            Event::ClientMessage(e) => {
                if e.type_ == wm_protocols && e.data.as_data32()[0] == wm_delete {
                    request = Some(Request::Quit);
                }
            }
            Event::ButtonPress(e) => {
                let button = if e.detail == 1 && view.show_hud && !view.show_notes
                    && !edit_mode && status_msg.is_none()
                {
                    control_at(win_w, win_h, e.event_x, e.event_y)
                } else {
                    None
                };
                status_msg = None;
                if view.pending.is_some() {
                    if e.detail == 1 {
                        let dialog = Dialog::new(f32::from(win_w), f32::from(win_h));
                        choice = dialog.click(e.event_x, e.event_y);
                    }
                } else if let Some(nav) = view.navigator.as_mut() {
                    let layout = Layout::new(win_w as usize, win_h as usize);
                    navigation = Some(nav.mouse(e.detail, e.event_x, e.event_y, &layout));
                } else if view.show_help {
                    view.show_help = false;
                    need_rerender = true;
                } else if let Some(control) = button {
                    match control {
                        Control::Search => status_msg = view.search(&deck, &all_edits, slide_idx),
                        Control::Notes => view.show_notes = true,
                        Control::Help => view.show_help = true,
                    }
                    need_rerender = true;
                } else if view.show_notes && i32::from(e.event_y) >= stage as i32 {
                    // A wheel event over the drawer must never advance the slide.
                    match e.detail {
                        4 => view.notes_scroll = view.notes_scroll.saturating_sub(3),
                        5 => view.notes_scroll = view.notes_scroll.saturating_add(3),
                        _ => {}
                    }
                    need_rerender = true;
                } else if edit_mode && e.detail == 1 {
                    let (ox, oy, emu_to_px) = slide_viewport(&deck, win_w as usize, stage);
                    let sx = (e.event_x as f32 - ox) / emu_to_px;
                    let sy = (e.event_y as f32 - oy) / emu_to_px;
                    // Hit-test topmost element first
                    if let Some(hb) = hitboxes
                        .iter()
                        .rev()
                        .find(|h| sx >= h.x && sx <= h.x + h.w && sy >= h.y && sy <= h.y + h.h)
                    {
                        selected_id = Some(hb.id.clone());
                        editing_text = false;
                        drag_state = Some((hb.id.clone(), e.event_x as f32, e.event_y as f32, hb.x, hb.y));
                    } else {
                        selected_id = None;
                        editing_text = false;
                        drag_state = None;
                    }
                    need_rerender = true;
                } else {
                    match e.detail {
                        1 | 5 => {
                            if e.detail == 1 && (e.event_x as u16) < win_w / 4 {
                                if slide_idx > 0 {
                                    slide_idx -= 1;
                                    selected_id = None;
                                    editing_text = false;
                                    need_rerender = true;
                                }
                            } else if slide_idx + 1 < deck.slide_paths.len() {
                                slide_idx += 1;
                                selected_id = None;
                                editing_text = false;
                                need_rerender = true;
                            }
                        }
                        4 => {
                            if slide_idx > 0 {
                                slide_idx -= 1;
                                selected_id = None;
                                editing_text = false;
                                need_rerender = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Event::MotionNotify(e) => {
                if edit_mode {
                    if let Some((ref id, start_mx, start_my, orig_x, orig_y)) = drag_state {
                        let (_, _, emu_to_px) = slide_viewport(&deck, win_w as usize, stage);
                        let dx = (e.event_x as f32 - start_mx) / emu_to_px;
                        let dy = (e.event_y as f32 - start_my) / emu_to_px;
                        all_edits
                            .entry(slide_idx)
                            .or_default()
                            .moved
                            .insert(id.clone(), (orig_x + dx, orig_y + dy));
                        need_rerender = true;
                    }
                }
            }
            Event::ButtonRelease(e) => {
                if e.detail == 1 {
                    drag_state = None;
                }
            }
            Event::KeyPress(e) => {
                status_msg = None;
                let ctrl = e.state.contains(KeyButMask::CONTROL);
                let per_key = kmap.keysyms_per_keycode as usize;
                let Some(index) = e.detail.checked_sub(min_kc) else { continue };
                let start = index as usize * per_key;
                let Some(row) = kmap.keysyms.get(start..start + per_key) else { continue };
                let sym = mapped_symbol(row, e.state);

                // Search and inline editing consume printable keys before shortcuts.
                if view.pending.is_some() {
                    choice = confirm::key(sym, ctrl);
                } else if let Some(nav) = view.navigator.as_mut() {
                    let layout = Layout::new(win_w as usize, win_h as usize);
                    navigation = Some(nav.key(sym, ctrl, layout.rows));
                } else if edit_mode && editing_text && !ctrl {
                    if sym == XK_ESCAPE {
                        editing_text = false;
                        need_rerender = true;
                    } else if let Some(ref sel) = selected_id {
                        if !matches!(sym, XK_RETURN | XK_BACKSPACE) && keysym_to_char(sym).is_none() {
                            continue;
                        }
                        let entry = all_edits.entry(slide_idx).or_default();
                        let cur = entry
                            .text_overrides
                            .entry(sel.clone())
                            .or_insert_with(|| {
                                hitboxes
                                    .iter()
                                    .find(|h| h.id == *sel)
                                    .and_then(|h| h.plain_text.clone())
                                    .unwrap_or_default()
                            });
                        match sym {
                            XK_BACKSPACE => {
                                cur.pop();
                                need_rerender = true;
                            }
                            XK_RETURN => {
                                cur.push('\n');
                                need_rerender = true;
                            }
                            _ => {
                                if let Some(ch) = keysym_to_char(sym) {
                                    cur.push(ch);
                                    need_rerender = true;
                                }
                            }
                        }
                    }
                } else if (ctrl && !editing_text && matches!(sym, 0x0066 | 0x0046 | 0x06c1 | 0x06e1))
                    || (!ctrl && matches!(sym, 0x0067 | 0x0047 | 0x06d0 | 0x06f0 | 0x002f))
                {
                    // Ctrl+F, G or /; also the corresponding Russian keyboard positions.
                    drag_state = None;
                    status_msg = view.search(&deck, &all_edits, slide_idx);
                    need_rerender = true;
                } else if view.show_notes && e.state.contains(KeyButMask::SHIFT)
                    && matches!(sym, XK_UP | XK_DOWN)
                {
                    view.notes_scroll = if sym == XK_UP {
                        view.notes_scroll.saturating_sub(1)
                    } else {
                        view.notes_scroll.saturating_add(1)
                    };
                    need_rerender = true;
                } else if confirm::save_shortcut(sym, ctrl) {
                    save = true;
                } else if !ctrl {
                    match sym {
                        0x0065 | 0x0045 | 0x06d5 | 0x06f5 => {
                            // 'e' / 'E' (or Russian 'у') — toggle Edit Mode
                            edit_mode = !edit_mode;
                            editing_text = false;
                            drag_state = None;
                            if !edit_mode {
                                selected_id = None;
                            }
                            need_rerender = true;
                        }
                        0x0077 | 0x0057 | 0x06c3 | 0x06e3 if edit_mode => save = true,
                        XK_DELETE | XK_BACKSPACE if edit_mode && selected_id.is_some() => {
                            if let Some(sel) = selected_id.take() {
                                all_edits.entry(slide_idx).or_default().deleted.insert(sel);
                                drag_state = None;
                                need_rerender = true;
                            }
                        }
                        XK_RETURN if edit_mode && selected_id.is_some() => {
                            if let Some(ref sel) = selected_id {
                                if hitboxes.iter().any(|h| h.id == *sel && h.is_text) {
                                    editing_text = true;
                                    need_rerender = true;
                                }
                            }
                        }
                        XK_RIGHT | XK_DOWN | XK_PAGE_DOWN | XK_SPACE | XK_RETURN => {
                            if slide_idx + 1 < deck.slide_paths.len() {
                                slide_idx += 1;
                                selected_id = None;
                                need_rerender = true;
                            }
                        }
                        XK_LEFT | XK_UP | XK_PAGE_UP | XK_BACKSPACE => {
                            if slide_idx > 0 {
                                slide_idx -= 1;
                                selected_id = None;
                                need_rerender = true;
                            }
                        }
                        XK_HOME => {
                            if slide_idx != 0 {
                                slide_idx = 0;
                                selected_id = None;
                                need_rerender = true;
                            }
                        }
                        XK_END => {
                            let last = deck.slide_paths.len().saturating_sub(1);
                            if slide_idx != last {
                                slide_idx = last;
                                selected_id = None;
                                need_rerender = true;
                            }
                        }
                        0x0031..=0x0039 => {
                            let target = (sym - 0x0031) as usize;
                            if target < deck.slide_paths.len() && target != slide_idx {
                                slide_idx = target;
                                selected_id = None;
                                need_rerender = true;
                            }
                        }
                        0x0066 | 0x0046 | 0x06c1 | 0x06e1 | XK_F11 => {
                            fullscreen = !fullscreen;
                            view.show_hud = !fullscreen;
                            toggle_fullscreen(&conn, win, root, wm_state, wm_fullscreen, fullscreen);
                            need_rerender = true;
                        }
                        0x006e | 0x004e | 0x06d4 | 0x06f4 => {
                            drag_state = None;
                            view.show_notes = !view.show_notes;
                            need_rerender = true;
                        }
                        0x0069 | 0x0049 | 0x06db | 0x06fb => {
                            view.show_hud = !view.show_hud;
                            need_rerender = true;
                        }
                        0x0068 | 0x0048 | 0x003f | 0x06d2 | 0x06f2 => {
                            drag_state = None;
                            view.show_help = !view.show_help;
                            need_rerender = true;
                        }
                        0x0072 | 0x0052 | 0x06cb | 0x06eb => request = Some(Request::Reload),
                        XK_ESCAPE => {
                            if view.show_help {
                                view.show_help = false;
                                need_rerender = true;
                            } else if edit_mode {
                                edit_mode = false;
                                selected_id = None;
                                drag_state = None;
                                need_rerender = true;
                            } else if view.show_notes {
                                view.show_notes = false;
                                need_rerender = true;
                            } else if fullscreen {
                                fullscreen = false;
                                view.show_hud = true;
                                toggle_fullscreen(&conn, win, root, wm_state, wm_fullscreen, false);
                                need_rerender = true;
                            } else {
                                request = Some(Request::Quit);
                            }
                        }
                        0x0071 | 0x0051 | 0x06ca | 0x06ea => request = Some(Request::Quit),
                        _ => {}
                    }
                }
            }
            _ => {}
        }

        if let Some(decision) = choice {
            let pending = view.pending.take();
            if decision != Choice::Cancel {
                request = pending;
                save = decision == Choice::Save;
            }
            need_rerender = true;
        }

        if save {
            editing_text = false;
            drag_state = None;
            match deck.save_edits(&all_edits) {
                Ok(()) => {
                    all_edits.clear();
                    status_msg = Some("Сохранено в .pptx".to_string());
                }
                Err(err) => {
                    // A failed save must never complete a pending quit or reload.
                    request = None;
                    status_msg = Some(format!("Ошибка сохранения: {err}"));
                }
            }
            need_rerender = true;
        }

        if let Some(action) = request {
            let dirty = all_edits.values().any(|edits| !edits.is_empty());
            if dirty && choice != Some(Choice::Discard) {
                drag_state = None;
                view.navigator = None;
                view.show_help = false;
                view.pending = Some(action);
            } else if action == Request::Quit {
                break;
            } else {
                match DeckIndex::open(&path) {
                    Ok(reloaded) => {
                        deck = reloaded;
                        all_edits.clear();
                        selected_id = None;
                        drag_state = None;
                        editing_text = false;
                        view.notes_scroll = 0;
                        slide_idx = slide_idx.min(deck.slide_paths.len() - 1);
                    }
                    Err(err) => status_msg = Some(format!("Ошибка загрузки: {err}")),
                }
            }
            need_rerender = true;
        }

        if let Some(action) = navigation {
            if let Action::Go(index) = action {
                slide_idx = index;
            }
            if action != Action::Stay {
                view.navigator = None;
            }
            need_rerender = true;
        }
        if slide_idx != previous {
            view.notes_scroll = 0;
            drag_state = None;
            selected_id = None;
            editing_text = false;
        }
        if need_resize {
            let _ = conn.free_pixmap(pixmap);
            pixmap = conn.generate_id().unwrap();
            let _ = conn.create_pixmap(depth, pixmap, win, win_w, win_h);
        }
        if need_rerender {
            hitboxes = render_to_pixmap(
                &conn,
                pixmap,
                gc,
                depth,
                &deck,
                &font_paths,
                all_edits.get(&slide_idx),
                slide_idx,
                win_w,
                win_h,
                &mut view,
                edit_mode,
                editing_text,
                selected_id.as_deref(),
                status_msg.as_deref(),
            );
            let _ = conn.copy_area(pixmap, win, gc, 0, 0, 0, 0, win_w, win_h);
            let _ = conn.flush();
        }
    }

    let _ = conn.free_pixmap(pixmap);
    let _ = conn.free_gc(gc);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_xkb_and_core_layout_state_translate_russian_letters() {
        let row = [0x006a, 0x004a, 0x06cf, 0x06ef];
        for layout in [KeyButMask::MOD5, KeyButMask::from(1u16 << 13)] {
            assert_eq!(keysym_to_char(mapped_symbol(&row, layout)), Some('о'));
            assert_eq!(keysym_to_char(mapped_symbol(&row, layout | KeyButMask::SHIFT)), Some('О'));
            assert_eq!(mapped_symbol(&[XK_DOWN], layout), XK_DOWN);
        }
    }

    #[test]
    fn typing_slide_numbers_with_caps_or_num_lock() {
        assert_eq!(mapped_symbol(&[49, 33], KeyButMask::LOCK), 49);
        assert_eq!(mapped_symbol(&[0xff9c, 0xffb1], KeyButMask::MOD2), 0xffb1);
    }
}
