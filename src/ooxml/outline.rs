//! Read only text parts for the navigator. No slide scenes, images or private notes
//! are loaded here; a single ZIP handle is reused in presentation order.
use super::{read_zip_text, DeckIndex, File, HashMap, SlideEdits, ZipArchive};
use roxmltree::Document;

pub struct Entry {
    pub title: String,
    pub detail: String,
}

impl DeckIndex {
    pub fn outline(&self, edits: &HashMap<usize, SlideEdits>) -> Result<Vec<Entry>, String> {
        let file = File::open(&self.path).map_err(|e| e.to_string())?;
        let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;
        Ok(self
            .slide_paths
            .iter()
            .enumerate()
            .map(|(i, part)| {
                read_zip_text(&mut archive, part)
                    .and_then(|xml| entry(&xml, edits.get(&i)))
                    // Never shift indices when an individual slide cannot be parsed.
                    .unwrap_or_else(|| Entry {
                        title: "Слайд недоступен".into(),
                        detail: String::new(),
                    })
            })
            .collect())
    }
}

// Read DrawingML paragraphs even when shape coordinates are inherited from a
// layout. Formatting runs are not word boundaries, but a:br and a:p are.
fn text_blocks(doc: &Document<'_>, edits: Option<&SlideEdits>) -> Vec<(bool, String)> {
    let mut blocks = Vec::new();
    for body in doc.descendants().filter(|n| n.has_tag_name("txBody")) {
        let Some(shape) = body
            .ancestors()
            .find(|n| matches!(n.tag_name().name(), "sp" | "cxnSp" | "graphicFrame"))
        else {
            continue;
        };
        // A table can have thousands of txBody nodes. Inspect just its
        // non-visual properties instead of scanning all cells for every cell.
        let metadata = shape
            .children()
            .find(|n| {
                matches!(
                    n.tag_name().name(),
                    "nvSpPr" | "nvCxnSpPr" | "nvGraphicFramePr"
                )
            })
            .unwrap_or(shape);
        let role = metadata
            .descendants()
            .find(|n| n.has_tag_name("ph"))
            .and_then(|ph| ph.attribute("type"))
            .unwrap_or("");
        if matches!(role, "hdr" | "ftr" | "dt" | "sldNum" | "sldImg") {
            continue;
        }
        let props = metadata.descendants().find(|n| n.has_tag_name("cNvPr"));
        if matches!(
            props.and_then(|n| n.attribute("hidden")),
            Some("1" | "true")
        ) {
            continue;
        }
        let id = props.and_then(|n| n.attribute("id")).unwrap_or("");
        if edits.is_some_and(|e| e.deleted.contains(id)) {
            continue;
        }
        let title = matches!(role, "title" | "ctrTitle");
        if let Some(text) = edits.and_then(|e| e.text_overrides.get(id)) {
            blocks.push((title, text.clone()));
            continue;
        }
        for paragraph in body.children().filter(|n| n.has_tag_name("p")) {
            let mut line = String::new();
            for node in paragraph.descendants() {
                match node.tag_name().name() {
                    "br" => line.push('\n'),
                    "t" => line.push_str(node.text().unwrap_or("")),
                    _ => {}
                }
            }
            if !line.trim().is_empty() {
                blocks.push((title, line));
            }
        }
    }
    blocks
}

pub(super) fn notes_text(doc: &Document<'_>) -> String {
    text_blocks(doc, None)
        .into_iter()
        .map(|(_, line)| line.trim().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

fn entry(xml: &str, edits: Option<&SlideEdits>) -> Option<Entry> {
    let doc = Document::parse(xml).ok()?;
    let mut lines = text_blocks(&doc, edits);
    lines.retain(|(_, text)| !text.trim().is_empty());
    let name = doc
        .descendants()
        .find(|n| n.has_tag_name("cSld"))
        .and_then(|n| n.attribute("name"))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let title = if let Some(pos) = lines.iter().position(|(title, _)| *title) {
        lines.remove(pos).1
    } else if let Some(name) = name {
        name.to_owned()
    } else if !lines.is_empty() {
        lines.remove(0).1
    } else {
        "Без заголовка".into()
    };
    Some(Entry {
        title: title.split_whitespace().collect::<Vec<_>>().join(" "),
        detail: lines
            .iter()
            .flat_map(|(_, text)| text.split_whitespace())
            .collect::<Vec<_>>()
            .join(" "),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const SLIDE: &str = r#"<sld><cSld name="Page"><spTree>
      <sp><cNvPr id="1"/><txBody><p><r><t>На</t></r><r><t>блюдения</t></r><br/><r><t>ночью</t></r></p></txBody></sp>
      <sp><cNvPr id="2"/><ph type="ctrTitle"/><txBody><p><r><t>Звёзды</t></r></p></txBody></sp>
      <graphicFrame><tbl><tc><txBody><p><r><t>Орион</t></r></p></txBody></tc></tbl></graphicFrame>
      <sp><cNvPr hidden="1"/><txBody><p><r><t>Скрыто</t></r></p></txBody></sp>
      </spTree></cSld></sld>"#;

    #[test]
    fn prefer_title_over_shape_order_and_name() {
        let row = entry(SLIDE, None).unwrap();
        assert_eq!(row.title, "Звёзды");
        assert_eq!(row.detail, "Наблюдения ночью Орион");
    }

    #[test]
    fn respect_pending_edits() {
        let mut edits = SlideEdits::default();
        edits.deleted.insert("1".into());
        edits
            .text_overrides
            .insert("2".into(), "Новый\nтекст".into());
        let row = entry(SLIDE, Some(&edits)).unwrap();
        assert_eq!(row.title, "Новый текст");
        assert_eq!(row.detail, "Орион");
        edits.deleted.insert("2".into());
        assert_eq!(entry(SLIDE, Some(&edits)).unwrap().title, "Page");
    }

    #[test]
    fn notes_keep_numeric_paragraphs_and_breaks_but_skip_fields() {
        let doc = Document::parse(
            r#"<notes>
          <sp><ph type="dt"/><txBody><p><t>01.01</t></p></txBody></sp>
          <sp><ph type="body"/><txBody><p><t>1</t></p><p><t>А</t><br/><t>Б</t></p></txBody></sp>
          <sp><ph type="sldNum"/><txBody><p><fld><t>42</t></fld></p></txBody></sp>
          <sp><ph type="ftr"/><txBody><p><t>footer</t></p></txBody></sp>
        </notes>"#,
        )
        .unwrap();
        assert_eq!(notes_text(&doc), "1\nА\nБ");
    }
}
