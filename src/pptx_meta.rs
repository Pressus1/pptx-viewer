use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use zip::ZipArchive;

#[derive(Debug, Clone, Default)]
pub struct SlideMeta {
    #[allow(dead_code)]
    pub index: usize,
    pub title: String,
    pub notes: String,
    pub transition: Option<String>,
    pub animation_count: usize,
}

#[derive(Debug, Clone, Default)]
pub struct DeckMeta {
    pub title: String,
    pub author: String,
    pub slides: Vec<SlideMeta>,
}

fn read_zip_text(archive: &mut ZipArchive<File>, name: &str) -> Option<String> {
    let mut entry = archive.by_name(name).ok()?;
    let mut buf = String::new();
    entry.read_to_string(&mut buf).ok()?;
    Some(buf)
}

fn resolve_target(base_dir: &str, target: &str) -> String {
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
            if let (Some(id), Some(target)) = (node.attribute("Id"), node.attribute("Target")) {
                let rtype = node.attribute("Type").unwrap_or("").to_string();
                map.insert(id.to_string(), (target.to_string(), rtype));
            }
        }
    }
    map
}

fn extract_paragraphs(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return out;
    };
    for p in doc.descendants().filter(|n| n.tag_name().name() == "p") {
        let mut line = String::new();
        for t in p.descendants().filter(|n| n.tag_name().name() == "t") {
            if let Some(txt) = t.text() {
                line.push_str(txt);
            }
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn extract_slide_info(xml: &str) -> (String, Option<String>, usize) {
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return (String::new(), None, 0);
    };

    // Prefer shape named !!chapter or first substantive text paragraph
    let mut title = String::new();
    for sp in doc.descendants().filter(|n| n.tag_name().name() == "sp") {
        let name = sp
            .descendants()
            .find(|n| n.tag_name().name() == "cNvPr")
            .and_then(|n| n.attribute("name"))
            .unwrap_or("");
        if name == "!!chapter" || name.to_lowercase().contains("title") {
            let mut text = String::new();
            for t in sp.descendants().filter(|n| n.tag_name().name() == "t") {
                if let Some(s) = t.text() {
                    if !text.is_empty() && !text.ends_with(' ') {
                        text.push(' ');
                    }
                    text.push_str(s.trim());
                }
            }
            if !text.trim().is_empty() {
                title = text.trim().to_string();
                break;
            }
        }
    }

    if title.is_empty() {
        let paras = extract_paragraphs(xml);
        if let Some(first) = paras.into_iter().find(|p| p.chars().count() > 3) {
            title = first;
        }
    }

    // Detect transition (Morph or standard)
    let mut transition = None;
    for node in doc.descendants() {
        if node.tag_name().name() == "morph" {
            let opt = node.attribute("option").unwrap_or("byObject");
            let dur = node
                .parent()
                .and_then(|p| {
                    p.attributes()
                        .find(|a| a.name() == "dur")
                        .map(|a| a.value().to_string())
                });
            transition = Some(match dur {
                Some(ms) => format!("Morph ({opt}, {ms} ms)"),
                None => format!("Morph ({opt})"),
            });
            break;
        }
    }
    if transition.is_none() {
        if let Some(tr) = doc.descendants().find(|n| n.tag_name().name() == "transition") {
            if let Some(child) = tr.children().find(|c| c.is_element()) {
                transition = Some(child.tag_name().name().to_string());
            }
        }
    }

    let anim_count = doc
        .descendants()
        .filter(|n| n.tag_name().name() == "animEffect" || n.tag_name().name() == "anim")
        .count();

    (title, transition, anim_count)
}

pub fn parse_deck_meta(path: &Path) -> Result<DeckMeta, String> {
    let file = File::open(path).map_err(|e| format!("Не удалось открыть файл: {e}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|e| format!("Некорректный PPTX/ZIP архив: {e}"))?;

    let mut meta = DeckMeta::default();

    // Core metadata
    if let Some(core_xml) = read_zip_text(&mut archive, "docProps/core.xml") {
        if let Ok(doc) = roxmltree::Document::parse(&core_xml) {
            for node in doc.descendants() {
                match node.tag_name().name() {
                    "title" => {
                        if let Some(t) = node.text() {
                            meta.title = t.trim().to_string();
                        }
                    }
                    "creator" => {
                        if let Some(c) = node.text() {
                            meta.author = c.trim().to_string();
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // Resolve ordered slide list from ppt/presentation.xml + rels
    let pres_rels = read_zip_text(&mut archive, "ppt/_rels/presentation.xml.rels")
        .map(|s| parse_rels(&s))
        .unwrap_or_default();

    let mut slide_paths = Vec::new();
    if let Some(pres_xml) = read_zip_text(&mut archive, "ppt/presentation.xml") {
        if let Ok(doc) = roxmltree::Document::parse(&pres_xml) {
            for sld_id in doc.descendants().filter(|n| n.tag_name().name() == "sldId") {
                if let Some(rid) = sld_id.attributes().find(|a| a.name() == "id" && a.namespace().is_some()) {
                    if let Some((target, _)) = pres_rels.get(rid.value()) {
                        slide_paths.push(resolve_target("ppt", target));
                    }
                }
            }
        }
    }

    // Fallback: scan ppt/slides/slide*.xml sorted numerically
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

    for (idx, slide_path) in slide_paths.iter().enumerate() {
        let slide_xml = read_zip_text(&mut archive, slide_path).unwrap_or_default();
        let (title, transition, animation_count) = extract_slide_info(&slide_xml);

        // Find linked notesSlide via slide rels
        let mut notes = String::new();
        if let Some(fname) = slide_path.rsplit('/').next() {
            let rels_path = format!("ppt/slides/_rels/{fname}.rels");
            if let Some(rels_xml) = read_zip_text(&mut archive, &rels_path) {
                let rels = parse_rels(&rels_xml);
                if let Some((target, _)) = rels
                    .values()
                    .find(|(_, rtype)| rtype.ends_with("/notesSlide"))
                {
                    let notes_path = resolve_target("ppt/slides", target);
                    if let Some(notes_xml) = read_zip_text(&mut archive, &notes_path) {
                        let paras = extract_paragraphs(&notes_xml);
                        // Filter out standalone slide number at the end if any
                        let cleaned: Vec<String> = paras
                            .into_iter()
                            .filter(|p| p != &(idx + 1).to_string())
                            .collect();
                        notes = cleaned.join("\n\n");
                    }
                }
            }
        }

        meta.slides.push(SlideMeta {
            index: idx + 1,
            title,
            notes,
            transition,
            animation_count,
        });
    }

    Ok(meta)
}
