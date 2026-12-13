mod pptx_meta;
mod renderer;

use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use pptx_meta::DeckMeta;
use renderer::{load_pptx, LoadedDeck};

const TRANSITION_DURATION: Duration = Duration::from_millis(220);

fn install_cyrillic_font(ctx: &egui::Context) {
    let candidates = [
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "system_cyrillic".to_owned(),
                egui::FontData::from_owned(bytes),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "system_cyrillic".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("system_cyrillic".to_owned());
            ctx.set_fonts(fonts);
            break;
        }
    }
}

fn configure_visuals(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = egui::Color32::from_rgb(18, 19, 22);
    visuals.panel_fill = egui::Color32::from_rgb(24, 26, 31);
    visuals.extreme_bg_color = egui::Color32::from_rgb(12, 13, 15);
    visuals.selection.bg_fill = egui::Color32::from_rgb(155, 67, 47);
    visuals.selection.stroke = egui::Stroke::new(1.5_f32, egui::Color32::from_rgb(246, 241, 231));
    ctx.set_visuals(visuals);
}

fn pick_pptx_file() -> Option<PathBuf> {
    let out = Command::new("zenity")
        .args([
            "--file-selection",
            "--title=Открыть презентацию PowerPoint",
            "--file-filter=Презентации (*.pptx) | *.pptx",
            "--file-filter=Все файлы | *",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let path_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path_str.is_empty() {
        None
    } else {
        Some(PathBuf::from(path_str))
    }
}

struct PptxViewerApp {
    deck_path: Option<PathBuf>,
    meta: DeckMeta,
    textures: Vec<egui::TextureHandle>,
    _tmp_guard: Option<tempfile::TempDir>,
    current: usize,
    prev_slide: Option<usize>,
    transition_start: Option<Instant>,

    loading_rx: Option<Receiver<Result<LoadedDeck, String>>>,
    loading_name: Option<String>,
    error_msg: Option<String>,

    show_sidebar: bool,
    show_notes: bool,
    grid_mode: bool,
    fullscreen: bool,
    zoom: f32,
}

impl PptxViewerApp {
    fn new(cc: &eframe::CreationContext<'_>, initial_path: Option<PathBuf>) -> Self {
        install_cyrillic_font(&cc.egui_ctx);
        configure_visuals(&cc.egui_ctx);

        let mut app = Self {
            deck_path: None,
            meta: DeckMeta::default(),
            textures: Vec::new(),
            _tmp_guard: None,
            current: 0,
            prev_slide: None,
            transition_start: None,
            loading_rx: None,
            loading_name: None,
            error_msg: None,
            show_sidebar: true,
            show_notes: false,
            grid_mode: false,
            fullscreen: false,
            zoom: 1.0,
        };

        if let Some(p) = initial_path {
            app.start_loading(p, &cc.egui_ctx);
        }
        app
    }

    fn start_loading(&mut self, path: PathBuf, ctx: &egui::Context) {
        self.error_msg = None;
        self.loading_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string());
        let (tx, rx) = mpsc::channel();
        self.loading_rx = Some(rx);
        let ctx_clone = ctx.clone();

        thread::spawn(move || {
            let res = load_pptx(&path);
            let _ = tx.send(res);
            ctx_clone.request_repaint();
        });
    }

    fn poll_loading(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.loading_rx else { return };
        if let Ok(result) = rx.try_recv() {
            self.loading_rx = None;
            self.loading_name = None;
            match result {
                Ok(deck) => {
                    self.textures = deck
                        .images
                        .into_iter()
                        .enumerate()
                        .map(|(i, img)| {
                            ctx.load_texture(
                                format!("slide_{i}"),
                                img,
                                egui::TextureOptions::LINEAR,
                            )
                        })
                        .collect();
                    self.deck_path = Some(deck.path);
                    self.meta = deck.meta;
                    self._tmp_guard = Some(deck._tmp_dir);
                    self.current = 0;
                    self.prev_slide = None;
                    self.transition_start = None;
                    self.zoom = 1.0;
                    self.grid_mode = false;
                }
                Err(err) => {
                    self.error_msg = Some(err);
                }
            }
        }
    }

    fn go_to(&mut self, target: usize) {
        if self.textures.is_empty() {
            return;
        }
        let clamped = target.min(self.textures.len() - 1);
        if clamped != self.current {
            self.prev_slide = Some(self.current);
            self.current = clamped;
            self.transition_start = Some(Instant::now());
        }
    }

    fn next_slide(&mut self) {
        if !self.textures.is_empty() && self.current + 1 < self.textures.len() {
            self.go_to(self.current + 1);
        }
    }

    fn prev_slide(&mut self) {
        if self.current > 0 {
            self.go_to(self.current - 1);
        }
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, enabled: bool) {
        self.fullscreen = enabled;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(enabled));
    }

    fn handle_input(&mut self, ctx: &egui::Context) {
        // Drag-and-drop .pptx files onto window
        let dropped: Option<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .find_map(|f| f.path.clone())
        });
        if let Some(path) = dropped {
            self.start_loading(path, ctx);
        }

        // Keyboard shortcuts
        ctx.input(|i| {
            if i.key_pressed(egui::Key::ArrowRight)
                || i.key_pressed(egui::Key::Space)
                || i.key_pressed(egui::Key::PageDown)
                || i.key_pressed(egui::Key::ArrowDown)
            {
                if !self.grid_mode {
                    self.next_slide();
                }
            }
            if i.key_pressed(egui::Key::ArrowLeft)
                || i.key_pressed(egui::Key::PageUp)
                || i.key_pressed(egui::Key::ArrowUp)
            {
                if !self.grid_mode {
                    self.prev_slide();
                }
            }
            if i.key_pressed(egui::Key::Home) {
                self.go_to(0);
            }
            if i.key_pressed(egui::Key::End) && !self.textures.is_empty() {
                self.go_to(self.textures.len() - 1);
            }
            if i.key_pressed(egui::Key::S) && !i.modifiers.ctrl {
                self.show_sidebar = !self.show_sidebar;
            }
            if i.key_pressed(egui::Key::N) && !i.modifiers.ctrl {
                self.show_notes = !self.show_notes;
            }
            if i.key_pressed(egui::Key::G) && !i.modifiers.ctrl {
                self.grid_mode = !self.grid_mode;
            }
            if i.key_pressed(egui::Key::F) || i.key_pressed(egui::Key::F11) {
                let next = !self.fullscreen;
                self.set_fullscreen(ctx, next);
            }
            if i.key_pressed(egui::Key::Escape) {
                if self.fullscreen {
                    self.set_fullscreen(ctx, false);
                } else if self.grid_mode {
                    self.grid_mode = false;
                }
            }
            if i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals) {
                self.zoom = (self.zoom + 0.15).min(3.0);
            }
            if i.key_pressed(egui::Key::Minus) {
                self.zoom = (self.zoom - 0.15).max(0.4);
            }
            if i.key_pressed(egui::Key::Num0) {
                self.zoom = 1.0;
            }
        });
    }

    fn render_top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("toolbar")
            .frame(
                egui::Frame::none()
                    .fill(egui::Color32::from_rgb(24, 26, 31))
                    .inner_margin(egui::Margin::symmetric(12.0, 8.0))
                    .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(42, 45, 52))),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("📂 Открыть...").clicked() {
                        if let Some(p) = pick_pptx_file() {
                            self.start_loading(p, ctx);
                        }
                    }

                    ui.separator();

                    let title = if !self.meta.title.is_empty() {
                        self.meta.title.clone()
                    } else if let Some(p) = &self.deck_path {
                        p.file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Презентация")
                            .to_string()
                    } else {
                        "PPTX Viewer (Rust)".to_string()
                    };
                    ui.strong(title);

                    if !self.textures.is_empty() {
                        ui.separator();

                        if ui.button("◀").clicked() {
                            self.prev_slide();
                        }
                        ui.label(format!("{:02} / {:02}", self.current + 1, self.textures.len()));
                        if ui.button("▶").clicked() {
                            self.next_slide();
                        }

                        if let Some(sm) = self.meta.slides.get(self.current) {
                            if let Some(tr) = &sm.transition {
                                ui.separator();
                                ui.colored_label(
                                    egui::Color32::from_rgb(218, 130, 102),
                                    format!("✨ {tr}"),
                                );
                            }
                            if sm.animation_count > 0 {
                                ui.weak(format!("· {} аним.", sm.animation_count));
                            }
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let fs_label = if self.fullscreen { "✕ Окно (F)" } else { "⛶ Показ (F)" };
                        if ui.button(fs_label).clicked() {
                            let next = !self.fullscreen;
                            self.set_fullscreen(ctx, next);
                        }

                        if !self.textures.is_empty() {
                            if ui.selectable_label(self.grid_mode, "⊞ Сетка (G)").clicked() {
                                self.grid_mode = !self.grid_mode;
                            }
                            if ui.selectable_label(self.show_notes, "📝 Заметки (N)").clicked() {
                                self.show_notes = !self.show_notes;
                            }
                            if ui.selectable_label(self.show_sidebar, "◧ Слайды (S)").clicked() {
                                self.show_sidebar = !self.show_sidebar;
                            }

                            ui.separator();
                            if ui.button("+").clicked() {
                                self.zoom = (self.zoom + 0.15).min(3.0);
                            }
                            if ui
                                .button(format!("{}%", (self.zoom * 100.0).round() as i32))
                                .clicked()
                            {
                                self.zoom = 1.0;
                            }
                            if ui.button("−").clicked() {
                                self.zoom = (self.zoom - 0.15).max(0.4);
                            }
                        }
                    });
                });
            });
    }

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        let mut clicked_idx = None;
        egui::SidePanel::left("thumbnails")
            .resizable(true)
            .default_width(210.0)
            .width_range(150.0..=320.0)
            .frame(
                egui::Frame::none()
                    .fill(egui::Color32::from_rgb(20, 22, 26))
                    .inner_margin(egui::Margin::same(10.0))
                    .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(38, 41, 48))),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let avail_w = ui.available_width() - 6.0;
                    for (idx, tex) in self.textures.iter().enumerate() {
                        let is_sel = idx == self.current;
                        let aspect = tex.size()[0] as f32 / tex.size()[1].max(1) as f32;
                        let thumb_h = avail_w / aspect;

                        let frame = egui::Frame::none()
                            .fill(if is_sel {
                                egui::Color32::from_rgb(44, 34, 32)
                            } else {
                                egui::Color32::from_rgb(28, 30, 36)
                            })
                            .rounding(6.0)
                            .inner_margin(4.0)
                            .stroke(if is_sel {
                                egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(196, 94, 68))
                            } else {
                                egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(46, 49, 58))
                            });

                        let resp = frame
                            .show(ui, |ui| {
                                let img = egui::Image::new((tex.id(), egui::vec2(avail_w - 8.0, thumb_h)))
                                    .rounding(3.0);
                                let r = ui.add(img.sense(egui::Sense::click()));
                                ui.horizontal(|ui| {
                                    ui.strong(format!("{:02}", idx + 1));
                                    if let Some(sm) = self.meta.slides.get(idx) {
                                        if !sm.title.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&sm.title)
                                                        .small()
                                                        .color(egui::Color32::from_gray(190)),
                                                )
                                                .truncate(),
                                            );
                                        }
                                    }
                                });
                                r
                            })
                            .inner;

                        if resp.clicked() {
                            clicked_idx = Some(idx);
                        }
                        ui.add_space(8.0);
                    }
                });
            });
        if let Some(idx) = clicked_idx {
            self.go_to(idx);
            self.grid_mode = false;
        }
    }

    fn render_notes(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("speaker_notes")
            .resizable(true)
            .default_height(155.0)
            .height_range(80.0..=380.0)
            .frame(
                egui::Frame::none()
                    .fill(egui::Color32::from_rgb(22, 24, 29))
                    .inner_margin(egui::Margin::symmetric(16.0, 10.0))
                    .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(42, 45, 52))),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(format!("📝 Заметки докладчика — слайд {:02}", self.current + 1));
                });
                ui.add_space(4.0);
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let notes = self
                        .meta
                        .slides
                        .get(self.current)
                        .map(|s| s.notes.as_str())
                        .unwrap_or("");
                    if notes.is_empty() {
                        ui.weak("Для этого слайда заметок нет.");
                    } else {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(notes)
                                    .size(14.0)
                                    .color(egui::Color32::from_gray(225)),
                            )
                            .wrap(),
                        );
                    }
                });
            });
    }

    fn render_grid(&mut self, ui: &mut egui::Ui) {
        let mut clicked_idx = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            let avail_w = ui.available_width();
            let cols = ((avail_w / 320.0).floor() as usize).clamp(2, 4);
            let spacing = 16.0;
            let card_w = (avail_w - spacing * (cols as f32 + 1.0)) / cols as f32;

            egui::Grid::new("slide_grid")
                .spacing([spacing, spacing])
                .show(ui, |ui| {
                    for (idx, tex) in self.textures.iter().enumerate() {
                        let is_sel = idx == self.current;
                        let aspect = tex.size()[0] as f32 / tex.size()[1].max(1) as f32;
                        let card_h = (card_w - 12.0) / aspect;

                        let frame = egui::Frame::none()
                            .fill(egui::Color32::from_rgb(26, 28, 34))
                            .rounding(8.0)
                            .inner_margin(6.0)
                            .stroke(if is_sel {
                                egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(196, 94, 68))
                            } else {
                                egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(48, 52, 60))
                            });

                        let clicked = frame
                            .show(ui, |ui| {
                                ui.set_width(card_w - 12.0);
                                let r = ui.add(
                                    egui::Image::new((tex.id(), egui::vec2(card_w - 12.0, card_h)))
                                        .rounding(4.0)
                                        .sense(egui::Sense::click()),
                                );
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.strong(format!("{:02}", idx + 1));
                                    if let Some(sm) = self.meta.slides.get(idx) {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&sm.title)
                                                    .small()
                                                    .color(egui::Color32::from_gray(200)),
                                            )
                                            .truncate(),
                                        );
                                    }
                                });
                                r.clicked()
                            })
                            .inner;

                        if clicked {
                            clicked_idx = Some(idx);
                        }

                        if (idx + 1) % cols == 0 {
                            ui.end_row();
                        }
                    }
                });
        });
        if let Some(idx) = clicked_idx {
            self.go_to(idx);
            self.grid_mode = false;
        }
    }

    fn render_slide_canvas(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let Some((curr_id, tex_size)) = self
            .textures
            .get(self.current)
            .map(|t| (t.id(), t.size_vec2()))
        else {
            return;
        };
        let prev_id = self
            .prev_slide
            .and_then(|idx| self.textures.get(idx).map(|t| t.id()));

        let avail = ui.available_size();
        let pad = if self.fullscreen { 0.0 } else { 24.0 };
        let max_w = (avail.x - pad * 2.0).max(64.0);
        let max_h = (avail.y - pad * 2.0).max(64.0);

        let scale = (max_w / tex_size.x).min(max_h / tex_size.y) * self.zoom;
        let draw_size = tex_size * scale;

        // Calculate smooth fade-in alpha if transitioning
        let mut alpha = 1.0_f32;
        if let Some(start) = self.transition_start {
            let t = (start.elapsed().as_secs_f32() / TRANSITION_DURATION.as_secs_f32()).clamp(0.0, 1.0);
            alpha = 1.0 - (1.0 - t).powi(3);
            if t < 1.0 {
                ctx.request_repaint();
            } else {
                self.transition_start = None;
                self.prev_slide = None;
            }
        }

        let mut nav_dir: i32 = 0;
        let fullscreen = self.fullscreen;
        let scroll = egui::ScrollArea::both().auto_shrink([false, false]);
        scroll.show(ui, |ui| {
            let content_size = egui::vec2(avail.x.max(draw_size.x + pad * 2.0), avail.y.max(draw_size.y + pad * 2.0));
            let (rect, response) = ui.allocate_exact_size(content_size, egui::Sense::click());
            let slide_rect = egui::Rect::from_center_size(rect.center(), draw_size);

            if !fullscreen {
                let shadow_rect = slide_rect.expand(4.0).translate(egui::vec2(0.0, 4.0));
                ui.painter().rect_filled(
                    shadow_rect,
                    6.0,
                    egui::Color32::from_black_alpha(110),
                );
            }

            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));

            if alpha < 1.0 {
                if let Some(pid) = prev_id {
                    ui.painter().image(pid, slide_rect, uv, egui::Color32::WHITE);
                }
            }

            let tint = egui::Color32::from_white_alpha((alpha * 255.0).round() as u8);
            ui.painter().image(curr_id, slide_rect, uv, tint);

            if response.clicked() && fullscreen {
                if let Some(pos) = response.interact_pointer_pos() {
                    if pos.x < rect.left() + rect.width() * 0.3 {
                        nav_dir = -1;
                    } else {
                        nav_dir = 1;
                    }
                }
            }
        });

        if nav_dir < 0 {
            self.prev_slide();
        } else if nav_dir > 0 {
            self.next_slide();
        }
    }
}

impl eframe::App for PptxViewerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_loading(ctx);
        self.handle_input(ctx);

        if !self.fullscreen {
            self.render_top_bar(ctx);
            if self.show_sidebar && !self.textures.is_empty() && !self.grid_mode {
                self.render_sidebar(ctx);
            }
            if self.show_notes && !self.textures.is_empty() {
                self.render_notes(ctx);
            }
        }

        let bg = if self.fullscreen {
            egui::Color32::BLACK
        } else {
            egui::Color32::from_rgb(14, 15, 18)
        };

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(bg))
            .show(ctx, |ui| {
                if let Some(name) = &self.loading_name {
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space(ui.available_height() * 0.38);
                            ui.spinner();
                            ui.add_space(12.0);
                            ui.heading(format!("Рендер презентации «{name}»..."));
                            ui.weak("LibreOffice + pdftoppm → GPU-текстуры");
                        });
                    });
                    return;
                }

                if let Some(err) = self.error_msg.clone() {
                    let mut chosen = None;
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space(ui.available_height() * 0.35);
                            ui.colored_label(egui::Color32::from_rgb(235, 100, 90), "Ошибка открытия");
                            ui.add_space(8.0);
                            ui.label(&err);
                            ui.add_space(12.0);
                            if ui.button("📂 Выбрать другой файл").clicked() {
                                chosen = pick_pptx_file();
                            }
                        });
                    });
                    if let Some(p) = chosen {
                        self.start_loading(p, ctx);
                    }
                    return;
                }

                if self.textures.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space(ui.available_height() * 0.34);
                            ui.heading("PPTX Viewer на Rust");
                            ui.add_space(8.0);
                            ui.weak("Перетащи файл .pptx в это окно или нажми кнопку ниже");
                            ui.add_space(16.0);
                            if ui.button("📂 Открыть презентацию (.pptx)").clicked() {
                                if let Some(p) = pick_pptx_file() {
                                    self.start_loading(p, ctx);
                                }
                            }
                            ui.add_space(20.0);
                            ui.weak("Клавиши: ←/→ (слайды) · F (показ) · N (заметки) · G (сетка) · S (панель)");
                        });
                    });
                    return;
                }

                if self.grid_mode && !self.fullscreen {
                    self.render_grid(ui);
                } else {
                    self.render_slide_canvas(ctx, ui);
                }
            });
    }
}

fn main() -> eframe::Result<()> {
    let initial = std::env::args().nth(1).map(PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([640.0, 420.0])
            .with_title("PPTX Viewer — Rust"),
        ..Default::default()
    };

    eframe::run_native(
        "PPTX Viewer — Rust",
        options,
        Box::new(move |cc| Ok(Box::new(PptxViewerApp::new(cc, initial)))),
    )
}
