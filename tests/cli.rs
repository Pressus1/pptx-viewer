//! Use a tiny presentation package with deliberately reversed slide filenames,
//! a standard slide -> layout -> master chain and a separate notes part.
//! Exercise the actual executable, without an X server or office suite.
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use zip::{write::SimpleFileOptions, ZipWriter};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "pptx-viewer-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let mut zip = ZipWriter::new(File::create(dir.join("test.pptx")).unwrap());
        let mut add = |name: &str, data: &str| {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        };
        add(
            "ppt/presentation.xml",
            r#"<p:presentation xmlns:p="urn:p" xmlns:r="urn:r">
            <p:sldIdLst><p:sldId id="301" r:id="a"/><p:sldId id="302" r:id="b"/></p:sldIdLst>
        </p:presentation>"#,
        );
        add(
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships>
            <Relationship Id="a" Type="urn:r/slide" Target="slides/slide2.xml"/>
            <Relationship Id="b" Type="urn:r/slide" Target="/ppt/slides/slide1.xml"/>
        </Relationships>"#,
        );
        add(
            "ppt/slides/slide2.xml",
            r#"<p:sld xmlns:p="urn:p" xmlns:a="urn:a"><p:cSld><p:spTree>
            <p:sp><p:nvSpPr><p:cNvPr id="4"/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr/>
            <p:txBody><a:p><a:r><a:t>Планеты</a:t></a:r></a:p></p:txBody></p:sp>
            <p:sp><p:nvSpPr><p:cNvPr id="5"/><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr><p:spPr/>
            <p:txBody><a:p><a:r><a:t>Мер</a:t></a:r><a:r><a:t>курий</a:t></a:r></a:p></p:txBody></p:sp>
        </p:spTree></p:cSld></p:sld>"#,
        );
        add(
            "ppt/slides/slide1.xml",
            r#"<sld><cSld name="Луна"><spTree/></cSld></sld>"#,
        );
        add(
            "ppt/slides/_rels/slide2.xml.rels",
            r#"<Relationships>
            <Relationship Id="layout" Type="urn:r/slideLayout" Target="../slideLayouts/l.xml"/>
            <Relationship Id="notes" Type="urn:r/notesSlide" Target="../notesSlides/n.xml"/>
        </Relationships>"#,
        );
        add(
            "ppt/notesSlides/n.xml",
            r#"<notes><sp><txBody><p><t>Не показывать</t></p></txBody></sp></notes>"#,
        );
        add(
            "ppt/slideLayouts/l.xml",
            r#"<sldLayout><spTree>
            <sp><nvSpPr><ph type="title"/></nvSpPr><spPr><xfrm><off x="400000" y="500000"/><ext cx="8000000" cy="900000"/></xfrm></spPr></sp>
            <sp><nvSpPr><ph idx="1"/></nvSpPr><spPr/></sp>
        </spTree></sldLayout>"#,
        );
        add(
            "ppt/slideLayouts/_rels/l.xml.rels",
            r#"<Relationships>
            <Relationship Id="master" Type="urn:r/slideMaster" Target="../slideMasters/m.xml"/>
        </Relationships>"#,
        );
        add(
            "ppt/slideMasters/m.xml",
            r#"<sldMaster>
            <sp><nvSpPr><ph idx="2" type="body"/></nvSpPr><spPr><xfrm><off x="400000" y="4000000"/><ext cx="8000000" cy="900000"/></xfrm></spPr></sp>
        </sldMaster>"#,
        );
        zip.finish().unwrap();
        Self(dir)
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_pptx-viewer"))
            .env_remove("DISPLAY")
            .current_dir(&self.0)
            .arg("test.pptx")
            .args(args)
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn outline_search_preserves_deck_order_and_excludes_notes() {
    let f = Fixture::new();
    for (args, expected) in [
        (vec!["--outline"], "1\tПланеты\n2\tЛуна\n"),
        (vec!["--find", "МЕРКУРИЙ"], "1\tПланеты\n"),
        (vec!["--find", "2"], "2\tЛуна\n"),
    ] {
        let result = f.run(&args);
        assert!(result.status.success());
        assert_eq!(String::from_utf8(result.stdout).unwrap(), expected);
    }
    let result = f.run(&["--find", "показывать"]);
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
}

#[test]
fn ppm_renders_layout_title_and_master_body_without_overlay() {
    let f = Fixture::new();
    assert!(f.run(&["--dump-ppm", "1", "out.ppm"]).status.success());
    let data = fs::read(f.0.join("out.ppm")).unwrap();
    let pixels = data.strip_prefix(b"P6\n1280 720\n255\n").unwrap();
    assert_eq!(pixels.len(), 1280 * 720 * 3);
    let ink = |from: usize, to: usize| {
        pixels[from * 1280 * 3..to * 1280 * 3]
            .iter()
            .any(|&v| v < 240)
    };
    assert!(ink(50, 150), "missing title");
    assert!(ink(410, 520), "missing body");
    assert!(!ink(600, 720), "unexpected footer, HUD or notes");
}

#[test]
fn invalid_export_never_overwrites_the_deck_or_picks_slide_one() {
    let f = Fixture::new();
    let path = f.0.join("test.pptx");
    let original = fs::read(&path).unwrap();
    for number in ["0", "3", "wrong"] {
        assert!(!f.run(&["--dump-ppm", number, "out.ppm"]).status.success());
        assert!(!f.0.join("out.ppm").exists());
    }
    #[cfg(unix)]
    {
        fs::hard_link(&path, f.0.join("alias.ppm")).unwrap();
        assert!(!f.run(&["--dump-ppm", "1", "alias.ppm"]).status.success());
    }
    assert_eq!(fs::read(path).unwrap(), original);
}
