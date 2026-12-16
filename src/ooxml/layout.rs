//! A slide placeholder usually stores its text but not its position. Resolve
//! its idx in the layout and, when necessary, the layout role in the master.
//! Never import example text or decorative shapes from either template.
use super::{parse_rels, parse_xfrm, read_zip_text, resolve_target, File, HashMap, ZipArchive};
use roxmltree::{Document, Node};

type Rect = (f32, f32, f32, f32);
type Relationships = HashMap<String, (String, String)>;

#[derive(Clone, Copy)]
pub(super) struct Slot {
    pub rect: Rect,
    pub is_title: bool,
}

pub(super) type Slots = HashMap<u32, Slot>;

fn placeholder<'a, 'input>(shape: Node<'a, 'input>) -> Option<Node<'a, 'input>> {
    shape
        .children()
        .find(|n| n.has_tag_name("nvSpPr"))?
        .descendants()
        .find(|n| n.has_tag_name("ph"))
}

fn index(ph: Node<'_, '_>) -> Option<u32> {
    ph.attribute("idx").unwrap_or("0").parse().ok()
}

fn role<'a>(ph: Node<'a, '_>) -> &'a str {
    match ph.attribute("type").unwrap_or("obj") {
        "ctrTitle" => "title",
        "obj" | "subTitle" => "body",
        role => role,
    }
}

pub(super) fn geometry(shape: Node<'_, '_>) -> Option<Rect> {
    let props = shape.children().find(|n| n.has_tag_name("spPr"))?;
    parse_xfrm(props.children().find(|n| n.has_tag_name("xfrm"))?)
}

pub(super) fn slot(shape: Node<'_, '_>, slots: &Slots) -> Option<Slot> {
    slots.get(&index(placeholder(shape)?)?).copied()
}

fn related_part(path: &str, rels: &Relationships, role: &str) -> Option<String> {
    let base = path.rsplit_once('/')?.0;
    let (target, _) = rels.values().find(|(_, kind)| kind.ends_with(role))?;
    Some(resolve_target(base, target))
}

fn resolve(layout: &Document<'_>, master: Option<&Document<'_>>) -> Slots {
    let mut slots = Slots::new();
    for shape in layout.descendants().filter(|n| n.has_tag_name("sp")) {
        let Some(ph) = placeholder(shape) else {
            continue;
        };
        let Some(idx) = index(ph) else {
            continue;
        };
        let kind = role(ph);
        let rect = geometry(shape).or_else(|| {
            master?
                .descendants()
                .filter(|n| n.has_tag_name("sp"))
                .find(|&sp| placeholder(sp).is_some_and(|p| role(p) == kind))
                .and_then(geometry)
        });
        if let Some(rect) = rect {
            slots.insert(
                idx,
                Slot {
                    rect,
                    is_title: kind == "title",
                },
            );
        }
    }
    slots
}

pub(super) fn read(
    archive: &mut ZipArchive<File>,
    slide: &Document<'_>,
    path: &str,
    relationships: &Relationships,
) -> Option<Slots> {
    // Avoid any additional ZIP reads for fully positioned presentations.
    let needs_layout = slide
        .descendants()
        .any(|n| n.has_tag_name("sp") && placeholder(n).is_some() && geometry(n).is_none());
    if !needs_layout {
        return None;
    }
    let layout_path = related_part(path, relationships, "/slideLayout")?;
    let xml = read_zip_text(archive, &layout_path)?;
    let layout = Document::parse(&xml).ok()?;
    let (base, name) = layout_path.rsplit_once('/')?;
    let master_xml = read_zip_text(archive, &format!("{base}/_rels/{name}.rels"))
        .and_then(|r| related_part(&layout_path, &parse_rels(&r), "/slideMaster"))
        .and_then(|p| read_zip_text(archive, &p));
    let master = master_xml.as_deref().and_then(|s| Document::parse(s).ok());
    Some(resolve(&layout, master.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;
    const LAYOUT: &str = r#"<sldLayout>
        <sp><nvSpPr><ph type="ctrTitle"/></nvSpPr><spPr/></sp>
        <sp><nvSpPr><ph idx="1"/></nvSpPr><spPr><xfrm><off x="40" y="60"/><ext cx="200" cy="80"/></xfrm></spPr></sp>
        <sp><nvSpPr><ph idx="3"/></nvSpPr><spPr/></sp>
        </sldLayout>"#;
    #[test]
    fn own_layout_takes_priority_and_master_matches_by_role_not_idx() {
        let master=Document::parse(r#"<sldMaster>
            <sp><nvSpPr><ph type="body" idx="1"/></nvSpPr><spPr><xfrm><off x="90" y="60"/><ext cx="210" cy="90"/></xfrm></spPr></sp>
            <sp><nvSpPr><ph type="title" idx="4"/></nvSpPr><spPr><xfrm><off x="10" y="12"/><ext cx="220" cy="40"/></xfrm></spPr></sp>
        </sldMaster>"#).unwrap();
        let layout = Document::parse(LAYOUT).unwrap();
        let slots = resolve(&layout, Some(&master));
        assert!(slots[&0].is_title);
        assert_eq!(slots[&0].rect, (10., 12., 220., 40.));
        assert_eq!(slots[&1].rect, (40., 60., 200., 80.));
        assert_eq!(slots[&3].rect, (90., 60., 210., 90.));
    }
    #[test]
    fn missing_master_preserves_known_slots_only() {
        let layout = Document::parse(LAYOUT).unwrap();
        let slots = resolve(&layout, None);
        assert_eq!(slots.len(), 1);
        assert!(slots.contains_key(&1));
    }
}
