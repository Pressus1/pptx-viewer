mod layout;
mod outline;
pub use outline::Entry;

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use zip::{ZipArchive, ZipWriter};

pub type Color = [u8; 4]; // R, G, B, A

#[derive(Debug, Clone, Default)]
pub struct SlideEdits {
    pub moved: HashMap<String, (f32, f32)>,
    pub deleted: HashSet<String>,
    pub text_overrides: HashMap<String, String>,
}

impl SlideEdits {
    pub fn is_empty(&self) -> bool {
        self.moved.is_empty() && self.deleted.is_empty() && self.text_overrides.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct DeckIndex {
    pub path: PathBuf,
    pub title: String,
    pub slide_w_emu: f32,
    pub slide_h_emu: f32,
    pub slide_paths: Vec<String>,
    pub theme_colors: HashMap<String, [u8; 3]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VertAnchor {
    Top,
    Middle,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontFamily {
    Sans,
    Serif,
}

#[derive(Debug, Clone)]
pub struct TextRun {
    pub text: String,
    pub size_pt: f32,
    pub bold: bool,
    #[allow(dead_code)]
    pub italic: bool,
    pub underline: bool,
    pub tracking_pt: f32,
    pub family: FontFamily,
    pub color: Color,
}

#[derive(Debug, Clone)]
pub struct Paragraph {
    pub align: TextAlign,
    pub line_spacing_pt: Option<f32>,
    pub line_spacing_pct: f32,
    pub space_before_pt: f32,
    pub space_after_pt: f32,
    pub bullet: Option<String>,
    pub runs: Vec<TextRun>,
}

#[derive(Debug, Clone)]
pub struct TextBody {
    pub wrap: bool,
    pub anchor: VertAnchor,
    pub pad_l_emu: f32,
    pub pad_r_emu: f32,
    pub pad_t_emu: f32,
    pub pad_b_emu: f32,
    pub paragraphs: Vec<Paragraph>,
}

#[derive(Debug, Clone)]
pub enum GeomKind {
    Rect,
    RoundRect(f32), // corner radius fraction of min(w,h)
    Ellipse,
    Line,
    Custom {
        path_w: f32,
        path_h: f32,
        polylines: Vec<(Vec<(f32, f32)>, bool)>, // (points, closed)
    },
}

#[derive(Debug, Clone)]
pub enum Element {
    Shape {
        id: String,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        geom: GeomKind,
        fill: Option<Color>,
        stroke: Option<(Color, f32)>, // color, width_emu
        text: Option<TextBody>,
    },
    Picture {
        id: String,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        zip_path: String,
        crop_l: f32,
        crop_r: f32,
        crop_t: f32,
        crop_b: f32,
    },
}

impl Element {
    pub fn id(&self) -> &str {
        match self {
            Element::Shape { id, .. } | Element::Picture { id, .. } => id,
        }
    }

    pub fn rect(&self) -> (f32, f32, f32, f32) {
        match self {
            Element::Shape { x, y, w, h, .. } | Element::Picture { x, y, w, h, .. } => {
                (*x, *y, *w, *h)
            }
        }
    }

    pub fn set_pos(&mut self, nx: f32, ny: f32) {
        match self {
            Element::Shape { x, y, .. } | Element::Picture { x, y, .. } => {
                *x = nx;
                *y = ny;
            }
        }
    }

    pub fn plain_text(&self) -> Option<String> {
        let Element::Shape {
            text: Some(tb), ..
        } = self
        else {
            return None;
        };
        let mut lines = Vec::new();
        for p in &tb.paragraphs {
            let mut s = String::new();
            for r in &p.runs {
                s.push_str(&r.text);
            }
            lines.push(s);
        }
        Some(lines.join("\n"))
    }

    pub fn set_plain_text(&mut self, new_text: &str) {
        let Element::Shape {
            text: Some(tb), ..
        } = self
        else {
            return;
        };
        let template_p = tb.paragraphs.first().cloned();
        let template_r = template_p
            .as_ref()
            .and_then(|p| p.runs.first().cloned())
            .unwrap_or(TextRun {
                text: String::new(),
                size_pt: 16.0,
                bold: false,
                italic: false,
                underline: false,
                tracking_pt: 0.0,
                family: FontFamily::Sans,
                color: [36, 40, 32, 255],
            });
        tb.paragraphs.clear();
        for line in new_text.split('\n') {
            let mut r = template_r.clone();
            r.text = line.to_string();
            let mut p = template_p.clone().unwrap_or(Paragraph {
                align: TextAlign::Left,
                line_spacing_pt: None,
                line_spacing_pct: 1.25,
                space_before_pt: 0.0,
                space_after_pt: 0.0,
                bullet: None,
                runs: Vec::new(),
            });
            p.runs = vec![r];
            tb.paragraphs.push(p);
        }
    }
}

impl SlideScene {
    pub fn apply_edits(&mut self, edits: &SlideEdits) {
        if edits.is_empty() {
            return;
        }
        self.elements.retain(|el| !edits.deleted.contains(el.id()));
        for el in &mut self.elements {
            if let Some(&(nx, ny)) = edits.moved.get(el.id()) {
                el.set_pos(nx, ny);
            }
            if let Some(txt) = edits.text_overrides.get(el.id()) {
                el.set_plain_text(txt);
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct SlideScene {
    pub bg_color: [u8; 3],
    pub elements: Vec<Element>,
    pub transition_label: Option<String>,
    pub notes: String,
}

#[derive(Debug, Clone, Copy)]
struct Transform {
    ox: f32,
    oy: f32,
    sx: f32,
    sy: f32,
}

impl Transform {
    fn identity() -> Self {
        Self {
            ox: 0.0,
            oy: 0.0,
            sx: 1.0,
            sy: 1.0,
        }
    }

    fn apply_rect(&self, x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
        (self.ox + x * self.sx, self.oy + y * self.sy, w * self.sx, h * self.sy)
    }
}

fn read_zip_text(archive: &mut ZipArchive<File>, name: &str) -> Option<String> {
    let mut entry = archive.by_name(name).ok()?;
    let mut buf = String::new();
    entry.read_to_string(&mut buf).ok()?;
    Some(buf)
}

pub fn resolve_target(base_dir: &str, target: &str) -> String {
    if let Some(stripped) = target.strip_prefix('/') {
        return stripped.to_string();
    }
    let mut parts: Vec<&str> = base_dir.split('/').filter(|s| !s.is_empty()).collect();
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn parse_rels(xml: &str) -> HashMap<String, (String, String)> {
    let mut map = HashMap::new();
    if let Ok(doc) = roxmltree::Document::parse(xml) {
        for node in doc.descendants().filter(|n| n.tag_name().name() == "Relationship") {
            if node.attribute("TargetMode") == Some("External") {
                continue;
            }
            if let (Some(id), Some(target)) = (node.attribute("Id"), node.attribute("Target")) {
                let rtype = node.attribute("Type").unwrap_or("").to_string();
                map.insert(id.to_string(), (target.to_string(), rtype));
            }
        }
    }
    map
}

fn parse_hex_rgb(s: &str) -> Option<[u8; 3]> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some([r, g, b])
}

fn parse_color_node(node: roxmltree::Node<'_, '_>, theme: &HashMap<String, [u8; 3]>) -> Option<Color> {
    let color_el = node.children().find(|c| {
        matches!(
            c.tag_name().name(),
            "srgbClr" | "schemeClr" | "sysClr" | "prstClr"
        )
    })?;

    let mut rgb = match color_el.tag_name().name() {
        "srgbClr" => parse_hex_rgb(color_el.attribute("val")?)?,
        "sysClr" => parse_hex_rgb(color_el.attribute("lastClr").unwrap_or("000000"))?,
        "schemeClr" => {
            let key = match color_el.attribute("val").unwrap_or("dk1") {
                "bg1" => "lt1",
                "tx1" => "dk1",
                "bg2" => "lt2",
                "tx2" => "dk2",
                other => other,
            };
            theme.get(key).copied().unwrap_or(match key {
                "lt1" | "lt2" => [255, 255, 255],
                _ => [36, 40, 32],
            })
        }
        "prstClr" => match color_el.attribute("val").unwrap_or("black") {
            "white" => [255, 255, 255],
            "black" => [0, 0, 0],
            "red" => [200, 40, 40],
            "gray" | "grey" => [128, 128, 128],
            _ => [36, 40, 32],
        },
        _ => return None,
    };

    let mut alpha = 255u8;
    for child in color_el.children().filter(|c| c.is_element()) {
        let val = child
            .attribute("val")
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(100000.0)
            / 100000.0;
        match child.tag_name().name() {
            "alpha" => alpha = (val.clamp(0.0, 1.0) * 255.0).round() as u8,
            "tint" => {
                for ch in &mut rgb {
                    *ch = (*ch as f32 * val + 255.0 * (1.0 - val)).clamp(0.0, 255.0) as u8;
                }
            }
            "shade" | "lumMod" => {
                for ch in &mut rgb {
                    *ch = (*ch as f32 * val).clamp(0.0, 255.0) as u8;
                }
            }
            "lumOff" => {
                for ch in &mut rgb {
                    *ch = (*ch as f32 + 255.0 * val).clamp(0.0, 255.0) as u8;
                }
            }
            _ => {}
        }
    }

    Some([rgb[0], rgb[1], rgb[2], alpha])
}

fn extract_fill(parent: roxmltree::Node<'_, '_>, theme: &HashMap<String, [u8; 3]>) -> Option<Color> {
    for child in parent.children().filter(|c| c.is_element()) {
        match child.tag_name().name() {
            "noFill" => return None,
            "solidFill" => return parse_color_node(child, theme),
            "gradFill" => {
                if let Some(gs) = child.descendants().find(|n| n.tag_name().name() == "gs") {
                    if let Some(c) = parse_color_node(gs, theme) {
                        return Some(c);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_xfrm(node: roxmltree::Node<'_, '_>) -> Option<(f32, f32, f32, f32)> {
    let off = node.children().find(|c| c.tag_name().name() == "off")?;
    let ext = node.children().find(|c| c.tag_name().name() == "ext")?;
    let x = off.attribute("x")?.parse::<f32>().ok()?;
    let y = off.attribute("y")?.parse::<f32>().ok()?;
    let w = ext.attribute("cx")?.parse::<f32>().ok()?;
    let h = ext.attribute("cy")?.parse::<f32>().ok()?;
    Some((x, y, w, h))
}

fn parse_geom(sp_pr: roxmltree::Node<'_, '_>) -> GeomKind {
    if let Some(prst) = sp_pr.children().find(|c| c.tag_name().name() == "prstGeom") {
        return match prst.attribute("prst").unwrap_or("rect") {
            "ellipse" => GeomKind::Ellipse,
            "roundRect" => GeomKind::RoundRect(0.12),
            "line" | "straightConnector1" => GeomKind::Line,
            _ => GeomKind::Rect,
        };
    }
    if let Some(cust) = sp_pr.children().find(|c| c.tag_name().name() == "custGeom") {
        let mut path_w = 0.0_f32;
        let mut path_h = 0.0_f32;
        let mut polylines = Vec::new();
        if let Some(path_lst) = cust.children().find(|c| c.tag_name().name() == "pathLst") {
            for path in path_lst.children().filter(|c| c.tag_name().name() == "path") {
                let pw = path.attribute("w").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
                let ph = path.attribute("h").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
                if pw > path_w {
                    path_w = pw;
                }
                if ph > path_h {
                    path_h = ph;
                }
                let mut cur: Vec<(f32, f32)> = Vec::new();
                for cmd in path.children().filter(|c| c.is_element()) {
                    match cmd.tag_name().name() {
                        "moveTo" => {
                            if cur.len() >= 2 {
                                polylines.push((std::mem::take(&mut cur), false));
                            } else {
                                cur.clear();
                            }
                            if let Some(pt) = cmd.children().find(|c| c.tag_name().name() == "pt") {
                                if let (Some(x), Some(y)) = (
                                    pt.attribute("x").and_then(|v| v.parse::<f32>().ok()),
                                    pt.attribute("y").and_then(|v| v.parse::<f32>().ok()),
                                ) {
                                    cur.push((x, y));
                                }
                            }
                        }
                        "lnTo" => {
                            if let Some(pt) = cmd.children().find(|c| c.tag_name().name() == "pt") {
                                if let (Some(x), Some(y)) = (
                                    pt.attribute("x").and_then(|v| v.parse::<f32>().ok()),
                                    pt.attribute("y").and_then(|v| v.parse::<f32>().ok()),
                                ) {
                                    cur.push((x, y));
                                }
                            }
                        }
                        "cubicBezTo" => {
                            let pts: Vec<(f32, f32)> = cmd
                                .children()
                                .filter(|c| c.tag_name().name() == "pt")
                                .filter_map(|pt| {
                                    Some((
                                        pt.attribute("x")?.parse::<f32>().ok()?,
                                        pt.attribute("y")?.parse::<f32>().ok()?,
                                    ))
                                })
                                .collect();
                            if pts.len() == 3 {
                                if let Some(&p0) = cur.last() {
                                    let (p1, p2, p3) = (pts[0], pts[1], pts[2]);
                                    for step in 1..=8 {
                                        let t = step as f32 / 8.0;
                                        let u = 1.0 - t;
                                        let x = u * u * u * p0.0
                                            + 3.0 * u * u * t * p1.0
                                            + 3.0 * u * t * t * p2.0
                                            + t * t * t * p3.0;
                                        let y = u * u * u * p0.1
                                            + 3.0 * u * u * t * p1.1
                                            + 3.0 * u * t * t * p2.1
                                            + t * t * t * p3.1;
                                        cur.push((x, y));
                                    }
                                }
                            }
                        }
                        "quadBezTo" => {
                            let pts: Vec<(f32, f32)> = cmd
                                .children()
                                .filter(|c| c.tag_name().name() == "pt")
                                .filter_map(|pt| {
                                    Some((
                                        pt.attribute("x")?.parse::<f32>().ok()?,
                                        pt.attribute("y")?.parse::<f32>().ok()?,
                                    ))
                                })
                                .collect();
                            if pts.len() == 2 {
                                if let Some(&p0) = cur.last() {
                                    let (p1, p2) = (pts[0], pts[1]);
                                    for step in 1..=6 {
                                        let t = step as f32 / 6.0;
                                        let u = 1.0 - t;
                                        let x = u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0;
                                        let y = u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1;
                                        cur.push((x, y));
                                    }
                                }
                            }
                        }
                        "close" => {
                            if cur.len() >= 2 {
                                polylines.push((std::mem::take(&mut cur), true));
                            } else {
                                cur.clear();
                            }
                        }
                        _ => {}
                    }
                }
                if cur.len() >= 2 {
                    polylines.push((cur, false));
                }
            }
        }
        return GeomKind::Custom {
            path_w,
            path_h,
            polylines,
        };
    }
    GeomKind::Rect
}

fn classify_font(name: &str) -> FontFamily {
    let lower = name.to_lowercase();
    if lower.contains("georgia")
        || lower.contains("serif")
        || lower.contains("times")
        || lower.contains("garamond")
        || lower.contains("palatino")
        || lower.contains("cambria")
    {
        FontFamily::Serif
    } else {
        FontFamily::Sans
    }
}

fn parse_text_body(
    tx_body: roxmltree::Node<'_, '_>,
    theme: &HashMap<String, [u8; 3]>,
    default_color: Color,
    default_size_pt: f32,
) -> Option<TextBody> {
    let body_pr = tx_body.children().find(|c| c.tag_name().name() == "bodyPr");
    let wrap = body_pr
        .and_then(|b| b.attribute("wrap"))
        .map(|v| v != "none")
        .unwrap_or(true);
    let anchor = match body_pr.and_then(|b| b.attribute("anchor")).unwrap_or("t") {
        "ctr" => VertAnchor::Middle,
        "b" => VertAnchor::Bottom,
        _ => VertAnchor::Top,
    };
    // Default OOXML text box insets: 91440 EMU (0.1") left/right, 45720 EMU (0.05") top/bottom
    let pad_l_emu = body_pr
        .and_then(|b| b.attribute("lIns"))
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(91440.0);
    let pad_r_emu = body_pr
        .and_then(|b| b.attribute("rIns"))
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(91440.0);
    let pad_t_emu = body_pr
        .and_then(|b| b.attribute("tIns"))
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(45720.0);
    let pad_b_emu = body_pr
        .and_then(|b| b.attribute("bIns"))
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(45720.0);

    let mut paragraphs = Vec::new();
    let mut has_any_text = false;

    for (p_idx, p) in tx_body
        .children()
        .filter(|c| c.tag_name().name() == "p")
        .enumerate()
    {
        let p_pr = p.children().find(|c| c.tag_name().name() == "pPr");
        let align = match p_pr.and_then(|n| n.attribute("algn")).unwrap_or("l") {
            "ctr" => TextAlign::Center,
            "r" => TextAlign::Right,
            _ => TextAlign::Left,
        };

        let mut line_spacing_pt = None;
        let mut line_spacing_pct = 1.22_f32;
        let mut space_before_pt = 0.0_f32;
        let mut space_after_pt = 0.0_f32;
        let mut bullet = None;

        if let Some(pp) = p_pr {
            if let Some(ls) = pp.children().find(|c| c.tag_name().name() == "lnSpc") {
                if let Some(pts) = ls.children().find(|c| c.tag_name().name() == "spcPts") {
                    if let Some(v) = pts.attribute("val").and_then(|s| s.parse::<f32>().ok()) {
                        line_spacing_pt = Some(v / 100.0);
                    }
                } else if let Some(pct) = ls.children().find(|c| c.tag_name().name() == "spcPct") {
                    if let Some(v) = pct.attribute("val").and_then(|s| s.parse::<f32>().ok()) {
                        line_spacing_pct = v / 100000.0;
                    }
                }
            }
            if let Some(sb) = pp.children().find(|c| c.tag_name().name() == "spcBef") {
                if let Some(pts) = sb.children().find(|c| c.tag_name().name() == "spcPts") {
                    if let Some(v) = pts.attribute("val").and_then(|s| s.parse::<f32>().ok()) {
                        space_before_pt = v / 100.0;
                    }
                }
            }
            if let Some(sa) = pp.children().find(|c| c.tag_name().name() == "spcAft") {
                if let Some(pts) = sa.children().find(|c| c.tag_name().name() == "spcPts") {
                    if let Some(v) = pts.attribute("val").and_then(|s| s.parse::<f32>().ok()) {
                        space_after_pt = v / 100.0;
                    }
                }
            }
            if let Some(bc) = pp.children().find(|c| c.tag_name().name() == "buChar") {
                if let Some(ch) = bc.attribute("char") {
                    bullet = Some(format!("{ch} "));
                }
            } else if pp.children().any(|c| c.tag_name().name() == "buAutoNum") {
                bullet = Some(format!("{}. ", p_idx + 1));
            }
        }

        let mut runs = Vec::new();
        for child in p.children().filter(|c| c.is_element()) {
            match child.tag_name().name() {
                "r" | "fld" => {
                    let text = child
                        .children()
                        .find(|c| c.tag_name().name() == "t")
                        .and_then(|t| t.text())
                        .unwrap_or("")
                        .to_string();
                    if !text.is_empty() {
                        has_any_text = true;
                    }
                    let r_pr = child.children().find(|c| c.tag_name().name() == "rPr");
                    let size_pt = r_pr
                        .and_then(|r| r.attribute("sz"))
                        .and_then(|v| v.parse::<f32>().ok())
                        .map(|v| v / 100.0)
                        .unwrap_or(default_size_pt);
                    let bold = r_pr.and_then(|r| r.attribute("b")) == Some("1");
                    let italic = r_pr.and_then(|r| r.attribute("i")) == Some("1");
                    let has_hlink = r_pr
                        .map(|r| r.children().any(|c| c.tag_name().name() == "hlinkClick"))
                        .unwrap_or(false);
                    let underline = r_pr
                        .and_then(|r| r.attribute("u"))
                        .map(|v| v != "none")
                        .unwrap_or(false)
                        || has_hlink;
                    let tracking_pt = r_pr
                        .and_then(|r| r.attribute("spc"))
                        .and_then(|v| v.parse::<f32>().ok())
                        .map(|v| v / 100.0)
                        .unwrap_or(0.0);
                    let family = r_pr
                        .and_then(|r| {
                            r.children()
                                .find(|c| matches!(c.tag_name().name(), "latin" | "cs" | "ea"))
                                .and_then(|f| f.attribute("typeface"))
                        })
                        .map(classify_font)
                        .unwrap_or(FontFamily::Sans);

                    let color = r_pr
                        .and_then(|r| extract_fill(r, theme))
                        .unwrap_or_else(|| {
                            if has_hlink {
                                let hc = theme.get("hlink").copied().unwrap_or([155, 67, 47]);
                                [hc[0], hc[1], hc[2], 255]
                            } else {
                                default_color
                            }
                        });

                    runs.push(TextRun {
                        text,
                        size_pt,
                        bold,
                        italic,
                        underline,
                        tracking_pt,
                        family,
                        color,
                    });
                }
                "br" => {
                    runs.push(TextRun {
                        text: "\n".to_string(),
                        size_pt: 14.0,
                        bold: false,
                        italic: false,
                        underline: false,
                        tracking_pt: 0.0,
                        family: FontFamily::Sans,
                        color: default_color,
                    });
                }
                _ => {}
            }
        }

        paragraphs.push(Paragraph {
            align,
            line_spacing_pt,
            line_spacing_pct,
            space_before_pt,
            space_after_pt,
            bullet,
            runs,
        });
    }

    if !has_any_text {
        return None;
    }

    Some(TextBody {
        wrap,
        anchor,
        pad_l_emu,
        pad_r_emu,
        pad_t_emu,
        pad_b_emu,
        paragraphs,
    })
}

fn parse_sp_tree(
    container: roxmltree::Node<'_, '_>,
    xf: Transform,
    slide_w: f32,
    slide_h: f32,
    rels: &HashMap<String, (String, String)>,
    theme: &HashMap<String, [u8; 3]>,
    slots: &layout::Slots,
    out: &mut Vec<Element>,
) {
    let dk1 = theme.get("dk1").copied().unwrap_or([36, 40, 32]);
    let default_text_color = [dk1[0], dk1[1], dk1[2], 255];

    for child in container.children().filter(|c| c.is_element()) {
        match child.tag_name().name() {
            "sp" | "cxnSp" => {
                let mut id = child
                    .descendants()
                    .find(|n| n.tag_name().name() == "cNvPr")
                    .and_then(|n| n.attribute("id"))
                    .unwrap_or("")
                    .to_string();
                let sp_pr = child.children().find(|c| c.has_tag_name("spPr")).unwrap_or(child);
                let mut default_size_pt = 18.;
                let (rx, ry, rw, rh) = if let Some(rect) = layout::geometry(child) {
                    rect
                } else if let Some(slot) = layout::slot(child, slots) {
                    // No local a:off to patch. Keep inherited boxes read-only
                    // rather than offering a drag that would be lost on save.
                    id.clear();
                    if slot.is_title {
                        default_size_pt = 32.;
                    }
                    slot.rect
                } else {
                    continue;
                };
                let (x, y, w, h) = xf.apply_rect(rx, ry, rw, rh);
                // Skip completely off-canvas shapes (e.g. staged Morph elements)
                if x + w < -50000.0 || x > slide_w + 50000.0 || y + h < -50000.0 || y > slide_h + 50000.0 {
                    continue;
                }

                let geom = parse_geom(sp_pr);
                let fill = extract_fill(sp_pr, theme);
                let stroke = sp_pr
                    .children()
                    .find(|c| c.tag_name().name() == "ln")
                    .and_then(|ln| {
                        let col = extract_fill(ln, theme)?;
                        let lw = ln
                            .attribute("w")
                            .and_then(|v| v.parse::<f32>().ok())
                            .unwrap_or(12700.0); // 1pt default
                        Some((col, lw * xf.sx.min(xf.sy)))
                    });

                let text = child
                    .children()
                    .find(|c| c.tag_name().name() == "txBody")
                    .and_then(|tb| parse_text_body(tb, theme, default_text_color, default_size_pt));

                if fill.is_some() || stroke.is_some() || text.is_some() {
                    out.push(Element::Shape {
                        id,
                        x,
                        y,
                        w,
                        h,
                        geom,
                        fill,
                        stroke,
                        text,
                    });
                }
            }
            "pic" => {
                let id = child
                    .descendants()
                    .find(|n| n.tag_name().name() == "cNvPr")
                    .and_then(|n| n.attribute("id"))
                    .unwrap_or("")
                    .to_string();
                let Some(sp_pr) = child.children().find(|c| c.tag_name().name() == "spPr") else {
                    continue;
                };
                let Some(xfrm) = sp_pr.children().find(|c| c.tag_name().name() == "xfrm") else {
                    continue;
                };
                let Some((rx, ry, rw, rh)) = parse_xfrm(xfrm) else {
                    continue;
                };
                let (x, y, w, h) = xf.apply_rect(rx, ry, rw, rh);
                // Critical RAM optimization: skip off-canvas staged Morph images BEFORE decoding!
                if x + w <= 0.0 || x >= slide_w || y + h <= 0.0 || y >= slide_h || w <= 0.0 || h <= 0.0 {
                    continue;
                }

                let Some(blip_fill) = child.children().find(|c| c.tag_name().name() == "blipFill") else {
                    continue;
                };
                let Some(blip) = blip_fill.children().find(|c| c.tag_name().name() == "blip") else {
                    continue;
                };
                let Some(rid) = blip.attributes().find(|a| a.name() == "embed").map(|a| a.value()) else {
                    continue;
                };
                let Some((target, _)) = rels.get(rid) else {
                    continue;
                };
                let zip_path = resolve_target("ppt/slides", target);

                let src_rect = blip_fill.children().find(|c| c.tag_name().name() == "srcRect");
                let crop_attr = |k: &str| -> f32 {
                    src_rect
                        .and_then(|sr| sr.attribute(k))
                        .and_then(|v| v.parse::<f32>().ok())
                        .map(|v| (v / 100000.0).clamp(0.0, 0.49))
                        .unwrap_or(0.0)
                };

                out.push(Element::Picture {
                    id,
                    x,
                    y,
                    w,
                    h,
                    zip_path,
                    crop_l: crop_attr("l"),
                    crop_r: crop_attr("r"),
                    crop_t: crop_attr("t"),
                    crop_b: crop_attr("b"),
                });
            }
            "grpSp" => {
                if let Some(grp_pr) = child.children().find(|c| c.tag_name().name() == "grpSpPr") {
                    if let Some(xfrm) = grp_pr.children().find(|c| c.tag_name().name() == "xfrm") {
                        if let Some((gx, gy, gw, gh)) = parse_xfrm(xfrm) {
                            let ch_off = xfrm.children().find(|c| c.tag_name().name() == "chOff");
                            let ch_ext = xfrm.children().find(|c| c.tag_name().name() == "chExt");
                            let cx = ch_off
                                .and_then(|n| n.attribute("x"))
                                .and_then(|v| v.parse::<f32>().ok())
                                .unwrap_or(0.0);
                            let cy = ch_off
                                .and_then(|n| n.attribute("y"))
                                .and_then(|v| v.parse::<f32>().ok())
                                .unwrap_or(0.0);
                            let cw = ch_ext
                                .and_then(|n| n.attribute("cx"))
                                .and_then(|v| v.parse::<f32>().ok())
                                .unwrap_or(gw.max(1.0));
                            let ch = ch_ext
                                .and_then(|n| n.attribute("cy"))
                                .and_then(|v| v.parse::<f32>().ok())
                                .unwrap_or(gh.max(1.0));

                            let sx = if cw.abs() > 1.0 { gw / cw } else { 1.0 };
                            let sy = if ch.abs() > 1.0 { gh / ch } else { 1.0 };
                            let child_xf = Transform {
                                ox: xf.ox + (gx - cx * sx) * xf.sx,
                                oy: xf.oy + (gy - cy * sy) * xf.sy,
                                sx: xf.sx * sx,
                                sy: xf.sy * sy,
                            };
                            parse_sp_tree(child, child_xf, slide_w, slide_h, rels, theme, slots, out);
                            continue;
                        }
                    }
                }
                parse_sp_tree(child, xf, slide_w, slide_h, rels, theme, slots, out);
            }
            "graphicFrame" => {
                // Basic table rendering support
                let Some(xfrm) = child.children().find(|c| c.tag_name().name() == "xfrm") else {
                    continue;
                };
                let Some((rx, ry, rw, rh)) = parse_xfrm(xfrm) else {
                    continue;
                };
                let (tx, ty, tw, _th) = xf.apply_rect(rx, ry, rw, rh);
                let Some(tbl) = child.descendants().find(|n| n.tag_name().name() == "tbl") else {
                    continue;
                };
                let col_widths: Vec<f32> = tbl
                    .descendants()
                    .filter(|n| n.tag_name().name() == "gridCol")
                    .filter_map(|c| c.attribute("w")?.parse::<f32>().ok())
                    .collect();
                let total_col_w: f32 = col_widths.iter().sum::<f32>().max(1.0);
                let col_scale = tw / total_col_w;

                let mut cur_y = ty;
                for tr in tbl.children().filter(|c| c.tag_name().name() == "tr") {
                    let row_h = tr
                        .attribute("h")
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(370000.0)
                        * xf.sy;
                    let mut cur_x = tx;
                    for (ci, tc) in tr.children().filter(|c| c.tag_name().name() == "tc").enumerate() {
                        let cw = col_widths.get(ci).copied().unwrap_or(total_col_w / 3.0) * col_scale;
                        let fill = tc
                            .children()
                            .find(|c| c.tag_name().name() == "tcPr")
                            .and_then(|pr| extract_fill(pr, theme));
                        let text = tc
                            .children()
                            .find(|c| c.tag_name().name() == "txBody")
                            .and_then(|tb| parse_text_body(tb, theme, default_text_color, 18.));
                        out.push(Element::Shape {
                            id: String::new(),
                            x: cur_x,
                            y: cur_y,
                            w: cw,
                            h: row_h,
                            geom: GeomKind::Rect,
                            fill,
                            stroke: Some(([180, 180, 180, 255], 9525.0)),
                            text,
                        });
                        cur_x += cw;
                    }
                    cur_y += row_h;
                }
            }
            _ => {}
        }
    }
}

impl DeckIndex {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
        let mut archive = ZipArchive::new(file).map_err(|e| format!("Invalid PPTX archive: {e}"))?;

        let mut title = String::new();
        if let Some(core_xml) = read_zip_text(&mut archive, "docProps/core.xml") {
            if let Ok(doc) = roxmltree::Document::parse(&core_xml) {
                if let Some(t) = doc.descendants().find(|n| n.tag_name().name() == "title").and_then(|n| n.text()) {
                    title = t.trim().to_string();
                }
            }
        }

        let mut theme_colors = HashMap::new();
        if let Some(theme_xml) = read_zip_text(&mut archive, "ppt/theme/theme1.xml") {
            if let Ok(doc) = roxmltree::Document::parse(&theme_xml) {
                if let Some(scheme) = doc.descendants().find(|n| n.tag_name().name() == "clrScheme") {
                    for child in scheme.children().filter(|c| c.is_element()) {
                        if let Some(c) = parse_color_node(child, &theme_colors) {
                            theme_colors.insert(child.tag_name().name().to_string(), [c[0], c[1], c[2]]);
                        }
                    }
                }
            }
        }

        let pres_rels = read_zip_text(&mut archive, "ppt/_rels/presentation.xml.rels")
            .map(|s| parse_rels(&s))
            .unwrap_or_default();

        let mut slide_w_emu = 12192000.0_f32; // 16:9 default (13.333 in)
        let mut slide_h_emu = 6858000.0_f32;  // 7.5 in
        let mut slide_paths = Vec::new();

        if let Some(pres_xml) = read_zip_text(&mut archive, "ppt/presentation.xml") {
            if let Ok(doc) = roxmltree::Document::parse(&pres_xml) {
                if let Some(sz) = doc.descendants().find(|n| n.tag_name().name() == "sldSz") {
                    if let (Some(cx), Some(cy)) = (
                        sz.attribute("cx").and_then(|v| v.parse::<f32>().ok()),
                        sz.attribute("cy").and_then(|v| v.parse::<f32>().ok()),
                    ) {
                        slide_w_emu = cx;
                        slide_h_emu = cy;
                    }
                }
                for sld_id in doc.descendants().filter(|n| n.tag_name().name() == "sldId") {
                    if let Some(rid) = sld_id
                        .attributes()
                        .find(|a| a.name() == "id" && a.namespace().is_some())
                    {
                        if let Some((target, _)) = pres_rels.get(rid.value()) {
                            slide_paths.push(resolve_target("ppt", target));
                        }
                    }
                }
            }
        }

        if slide_paths.is_empty() {
            let mut names: Vec<String> = (0..archive.len())
                .filter_map(|i| archive.by_index(i).ok().map(|f| f.name().to_string()))
                .filter(|n| n.starts_with("ppt/slides/slide") && n.ends_with(".xml"))
                .collect();
            names.sort_by_key(|n| {
                n.trim_start_matches("ppt/slides/slide")
                    .trim_end_matches(".xml")
                    .parse::<usize>()
                    .unwrap_or(usize::MAX)
            });
            slide_paths = names;
        }

        if slide_paths.is_empty() {
            return Err("No slides found in PPTX.".into());
        }

        Ok(Self {
            path: path.to_path_buf(),
            title,
            slide_w_emu,
            slide_h_emu,
            slide_paths,
            theme_colors,
        })
    }

    pub fn load_slide(&self, idx: usize, include_notes: bool) -> Result<SlideScene, String> {
        let slide_path = self
            .slide_paths
            .get(idx)
            .ok_or_else(|| "Slide index out of range".to_string())?;

        let file = File::open(&self.path).map_err(|e| e.to_string())?;
        let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;

        let slide_xml = read_zip_text(&mut archive, slide_path)
            .ok_or_else(|| format!("Missing {slide_path}"))?;
        let fname = slide_path.rsplit('/').next().unwrap_or("slide1.xml");
        let rels_path = format!("ppt/slides/_rels/{fname}.rels");
        let rels = read_zip_text(&mut archive, &rels_path)
            .map(|s| parse_rels(&s))
            .unwrap_or_default();

        let doc = roxmltree::Document::parse(&slide_xml).map_err(|e| e.to_string())?;

        // Background color (fallback to theme lt1 / white)
        let mut bg_color = self.theme_colors.get("lt1").copied().unwrap_or([255, 255, 255]);
        if let Some(bg_pr) = doc.descendants().find(|n| n.tag_name().name() == "bgPr") {
            if let Some(c) = extract_fill(bg_pr, &self.theme_colors) {
                bg_color = [c[0], c[1], c[2]];
            }
        }

        // Transition label
        let mut transition_label = None;
        for node in doc.descendants() {
            if node.tag_name().name() == "morph" {
                let opt = node.attribute("option").unwrap_or("byObject");
                let dur = node
                    .parent()
                    .and_then(|p| p.attributes().find(|a| a.name() == "dur").map(|a| a.value()));
                transition_label = Some(match dur {
                    Some(ms) => format!("Morph · {opt} · {ms}ms"),
                    None => format!("Morph · {opt}"),
                });
                break;
            }
        }

        let mut elements = Vec::new();
        if let Some(sp_tree) = doc.descendants().find(|n| n.tag_name().name() == "spTree") {
            let slots = layout::read(&mut archive, &doc, slide_path, &rels).unwrap_or_default();
            parse_sp_tree(
                sp_tree,
                Transform::identity(),
                self.slide_w_emu,
                self.slide_h_emu,
                &rels,
                &self.theme_colors,
                &slots,
                &mut elements,
            );
        }

        let mut notes = String::new();
        if include_notes {
            if let Some((target, _)) = rels.values().find(|(_, rt)| rt.ends_with("/notesSlide")) {
                let notes_path = resolve_target("ppt/slides", target);
                if let Some(notes_xml) = read_zip_text(&mut archive, &notes_path) {
                    if let Ok(ndoc) = roxmltree::Document::parse(&notes_xml) {
                        notes = outline::notes_text(&ndoc);
                    }
                }
            }
        }

        Ok(SlideScene {
            bg_color,
            elements,
            transition_label,
            notes,
        })
    }

    /// Losslessly patches modified slide XMLs back into the .pptx ZIP archive via atomic rename.
    pub fn save_edits(&self, all_edits: &HashMap<usize, SlideEdits>) -> Result<(), String> {
        let mut by_path: HashMap<&str, &SlideEdits> = HashMap::new();
        for (&idx, edits) in all_edits {
            if !edits.is_empty() {
                let path = self.slide_paths.get(idx).ok_or("Слайд не найден")?;
                by_path.insert(path.as_str(), edits);
            }
        }
        if by_path.is_empty() {
            return Ok(());
        }

        let input = File::open(&self.path).map_err(|e| e.to_string())?;
        let permissions = input.metadata().map_err(|e| e.to_string())?.permissions();
        let mut archive = ZipArchive::new(input).map_err(|e| e.to_string())?;
        let tmp_path = self.path.with_extension(format!("pptx.{}.tmp", std::process::id()));
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let temp = options.open(&tmp_path).map_err(|e| e.to_string())?;
        let result = (|| -> Result<(), String> {
            let mut out = ZipWriter::new(temp);
            out.set_raw_comment(archive.comment().into());
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
                let Some(edits) = by_path.remove(entry.name()) else {
                    // Copy photos and other untouched parts in compressed form.
                    out.raw_copy_file(entry).map_err(|e| e.to_string())?;
                    continue;
                };
                let mut xml = String::new();
                entry.read_to_string(&mut xml).map_err(|e| e.to_string())?;
                let patched = patch_slide_xml(&xml, edits)?;
                out.start_file(entry.name(), entry.options()).map_err(|e| e.to_string())?;
                out.write_all(patched.as_bytes()).map_err(|e| e.to_string())?;
            }
            if !by_path.is_empty() {
                return Err("В исходном файле отсутствует изменённый слайд".into());
            }
            let file = out.finish().map_err(|e| e.to_string())?;
            file.set_permissions(permissions).map_err(|e| e.to_string())?;
            file.sync_all().map_err(|e| e.to_string())?;
            std::fs::rename(&tmp_path, &self.path).map_err(|e| e.to_string())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp_path);
        }
        result
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Applies delete, move (a:off), and plain-text edits to slide XML using exact roxmltree byte ranges,
/// leaving unrelated XML such as transitions and animations intact.
fn patch_slide_xml(xml: &str, edits: &SlideEdits) -> Result<String, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    let mut patches: Vec<(std::ops::Range<usize>, String)> = Vec::new();

    if let Some(sp_tree) = doc.descendants().find(|n| n.tag_name().name() == "spTree") {
        for child in sp_tree.children().filter(|c| {
            matches!(c.tag_name().name(), "sp" | "pic" | "cxnSp")
        }) {
            let Some(id) = child
                .descendants()
                .find(|n| n.tag_name().name() == "cNvPr")
                .and_then(|n| n.attribute("id"))
            else {
                continue;
            };

            if edits.deleted.contains(id) {
                patches.push((child.range(), String::new()));
                continue;
            }

            if let Some(&(nx, ny)) = edits.moved.get(id) {
                if let Some(off) = child
                    .children()
                    .find(|c| c.tag_name().name() == "spPr")
                    .and_then(|sp| sp.children().find(|c| c.tag_name().name() == "xfrm"))
                    .and_then(|xf| xf.children().find(|c| c.tag_name().name() == "off"))
                {
                    let rep = format!(r#"<a:off x="{}" y="{}"/>"#, nx.round() as i64, ny.round() as i64);
                    patches.push((off.range(), rep));
                }
            }

            if let Some(new_txt) = edits.text_overrides.get(id) {
                if let Some(tx_body) = child.children().find(|c| c.tag_name().name() == "txBody") {
                    let paras: Vec<_> = tx_body
                        .children()
                        .filter(|c| c.tag_name().name() == "p")
                        .collect();
                    if let (Some(first_p), Some(last_p)) = (paras.first(), paras.last()) {
                        let p_pr_xml = first_p
                            .children()
                            .find(|c| c.tag_name().name() == "pPr")
                            .map(|n| &xml[n.range()])
                            .unwrap_or("");
                        let r_pr_xml = first_p
                            .children()
                            .find(|c| c.tag_name().name() == "r")
                            .and_then(|r| r.children().find(|c| c.tag_name().name() == "rPr"))
                            .map(|n| &xml[n.range()])
                            .unwrap_or("");

                        let mut built = String::new();
                        for line in new_txt.split('\n') {
                            built.push_str("<a:p>");
                            built.push_str(p_pr_xml);
                            built.push_str("<a:r>");
                            built.push_str(r_pr_xml);
                            built.push_str("<a:t>");
                            built.push_str(&xml_escape(line));
                            built.push_str("</a:t></a:r></a:p>");
                        }
                        let range = first_p.range().start..last_p.range().end;
                        patches.push((range, built));
                    }
                }
            }
        }
    }

    // Never claim success if an object disappeared or cannot be patched.
    // Deleting an object supersedes earlier drags and text edits to that object.
    let expected = edits.deleted.len()
        + edits.moved.keys().chain(edits.text_overrides.keys())
            .filter(|id| !edits.deleted.contains(*id)).count();
    if patches.len() != expected {
        return Err("Не удалось записать все изменённые объекты. Оригинал не изменён.".into());
    }

    // Apply patches from end to start so earlier byte offsets remain valid!
    patches.sort_by(|a, b| b.0.start.cmp(&a.0.start));
    let mut out = xml.to_string();
    for (range, rep) in patches {
        if range.start <= range.end && range.end <= out.len() {
            out.replace_range(range, &rep);
        }
    }
    roxmltree::Document::parse(&out).map_err(|e| format!("Ошибка проверки XML: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod save_tests {
    use super::*;

    const XML: &str = r#"<slide xmlns:a="urn:a"><spTree><sp><cNvPr id="7"/>
      <spPr><a:xfrm><a:off x="10" y="15"/></a:xfrm></spPr>
      <txBody><a:p><a:r><a:t>Текст</a:t></a:r></a:p></txBody>
    </sp></spTree><transition><morph/></transition></slide>"#;

    #[test]
    fn move_text_and_delete_preserve_transition() {
        let mut edits = SlideEdits::default();
        edits.moved.insert("7".into(), (30., 45.));
        edits.text_overrides.insert("7".into(), "А & Б < В".into());
        let changed = patch_slide_xml(XML, &edits).unwrap();
        assert!(changed.contains("А &amp; Б &lt; В"));
        assert!(changed.contains(r#"<a:off x="30" y="45"/>"#));
        assert!(changed.contains("<transition><morph/></transition>"));
        edits.deleted.insert("7".into());
        let deleted = patch_slide_xml(XML, &edits).unwrap();
        assert!(!deleted.contains("<sp>"));
        assert!(deleted.contains("<transition><morph/></transition>"));
    }

    #[test]
    fn missing_object_and_invalid_xml_report_errors() {
        let mut edits = SlideEdits::default();
        edits.deleted.insert("8".into());
        assert!(patch_slide_xml(XML, &edits).is_err());
        assert!(patch_slide_xml("<incomplete", &edits).is_err());
    }
}
