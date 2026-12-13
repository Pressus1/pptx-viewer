mod canvas;
mod font_store;
mod ooxml;

use std::collections::HashMap;
use std::path::PathBuf;
use std::process;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use canvas::{dump_slide_ppm, render_slide_banded, slide_viewport, OverlayOpts};
use font_store::FontPaths;
use ooxml::{DeckIndex, SlideEdits};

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
    eprintln!("  pptx-viewer <file.pptx> --dump-ppm <slide_1based> <out.ppm>");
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
    show_hud: bool,
    show_notes: bool,
    show_help: bool,
    edit_mode: bool,
    editing_text: bool,
    selected_id: Option<&str>,
    status_msg: Option<&str>,
) -> Vec<HitBox> {
    let Ok(mut scene) = deck.load_slide(slide_idx, show_notes) else {
        return Vec::new();
    };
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
        show_hud,
        show_notes,
        show_help,
        edit_mode,
        editing_text,
        selected_id,
        status_msg,
        transition_label: scene.transition_label.as_deref(),
        notes: &scene.notes,
    };
    render_slide_banded(
        deck,
        &scene,
        font_paths,
        win_w as usize,
        win_h as usize,
        &overlay,
        |y0, bh, bgrx| {
            let _ = conn.put_image(
                ImageFormat::Z_PIXMAP,
                pixmap,
                gc,
                win_w,
                bh,
                0,
                y0 as i16,
                0,
                depth,
                bgrx,
            );
        },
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
    let font_paths = FontPaths::discover();

    if args.len() >= 5 && args[2] == "--dump-ppm" {
        let slide_num: usize = args[3].parse::<usize>().unwrap_or(1).saturating_sub(1);
        let out_path = PathBuf::from(&args[4]);
        if let Err(e) = dump_slide_ppm(&deck, slide_num, &font_paths, 1280, 720, &out_path) {
            eprintln!("Ошибка рендера: {e}");
            process::exit(1);
        }
        return;
    }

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
    let kmap = conn
        .get_keyboard_mapping(min_kc, max_kc - min_kc + 1)
        .unwrap()
        .reply()
        .unwrap();
    let syms_per_kc = kmap.keysyms_per_keycode as usize;
    let keysym_for = |keycode: u8, state: KeyButMask| -> u32 {
        if keycode < min_kc || syms_per_kc == 0 {
            return 0;
        }
        let base = (keycode - min_kc) as usize * syms_per_kc;
        let shift = state.contains(KeyButMask::SHIFT) ^ state.contains(KeyButMask::LOCK);
        // X11 group 2 (Russian layout when active via ISO_Next_Group) uses bits 13..14 in state
        let group = ((u16::from(state) >> 13) & 0x3) as usize;
        let col = group * 2 + usize::from(shift);
        let sym = kmap.keysyms.get(base + col).copied().unwrap_or(0);
        if sym != 0 {
            return sym;
        }
        let fallback_col = usize::from(shift);
        let sym2 = kmap.keysyms.get(base + fallback_col).copied().unwrap_or(0);
        if sym2 != 0 {
            sym2
        } else {
            kmap.keysyms.get(base).copied().unwrap_or(0)
        }
    };

    let mut pixmap = conn.generate_id().unwrap();
    conn.create_pixmap(depth, pixmap, win, win_w, win_h).unwrap();

    let mut slide_idx: usize = 0;
    let mut fullscreen = false;
    let mut show_hud = true;
    let mut show_notes = false;
    let mut show_help = false;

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
        show_hud,
        show_notes,
        show_help,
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

        match ev {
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
                if e.data.as_data32()[0] == wm_delete {
                    break;
                }
            }
            Event::ButtonPress(e) => {
                status_msg = None;
                if edit_mode && e.detail == 1 {
                    let (ox, oy, emu_to_px) = slide_viewport(&deck, win_w as usize, win_h as usize);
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
                        let (_, _, emu_to_px) = slide_viewport(&deck, win_w as usize, win_h as usize);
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
                let sym = keysym_for(e.detail, e.state);

                // Inline plain-text editing mode
                if edit_mode && editing_text {
                    if sym == XK_ESCAPE {
                        editing_text = false;
                        need_rerender = true;
                    } else if let Some(ref sel) = selected_id {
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
                } else if ctrl && (sym == 0x0073 || sym == 0x0053 || sym == 0x06d9 || sym == 0x06f9) {
                    // Ctrl+S (Latin or Russian layout 'ы') -> Save to .pptx!
                    match deck.save_edits(&all_edits) {
                        Ok(()) => {
                            all_edits.clear();
                            status_msg = Some("Сохранено в .pptx".to_string());
                        }
                        Err(err) => {
                            status_msg = Some(format!("Ошибка: {err}"));
                        }
                    }
                    need_rerender = true;
                } else {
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
                        0x0077 | 0x0057 if edit_mode => {
                            // 'w' / 'W' shortcut to save in Edit Mode
                            match deck.save_edits(&all_edits) {
                                Ok(()) => {
                                    all_edits.clear();
                                    status_msg = Some("Сохранено в .pptx".to_string());
                                }
                                Err(err) => {
                                    status_msg = Some(format!("Ошибка: {err}"));
                                }
                            }
                            need_rerender = true;
                        }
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
                        0x0066 | 0x0046 | XK_F11 => {
                            fullscreen = !fullscreen;
                            show_hud = !fullscreen;
                            toggle_fullscreen(&conn, win, root, wm_state, wm_fullscreen, fullscreen);
                            need_rerender = true;
                        }
                        0x006e | 0x004e => {
                            show_notes = !show_notes;
                            need_rerender = true;
                        }
                        0x0069 | 0x0049 => {
                            show_hud = !show_hud;
                            need_rerender = true;
                        }
                        0x0068 | 0x0048 | 0x003f => {
                            show_help = !show_help;
                            need_rerender = true;
                        }
                        0x0072 | 0x0052 => {
                            if let Ok(reloaded) = DeckIndex::open(&path) {
                                deck = reloaded;
                                all_edits.clear();
                                selected_id = None;
                                if slide_idx >= deck.slide_paths.len() {
                                    slide_idx = deck.slide_paths.len().saturating_sub(1);
                                }
                                need_rerender = true;
                            }
                        }
                        XK_ESCAPE => {
                            if show_help {
                                show_help = false;
                                need_rerender = true;
                            } else if edit_mode {
                                edit_mode = false;
                                selected_id = None;
                                drag_state = None;
                                need_rerender = true;
                            } else if fullscreen {
                                fullscreen = false;
                                show_hud = true;
                                toggle_fullscreen(&conn, win, root, wm_state, wm_fullscreen, false);
                                need_rerender = true;
                            } else {
                                break;
                            }
                        }
                        0x0071 | 0x0051 => break,
                        _ => {}
                    }
                }
            }
            _ => {}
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
                show_hud,
                show_notes,
                show_help,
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
