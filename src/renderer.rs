use std::path::{Path, PathBuf};
use std::process::Command;

use eframe::egui;
use tempfile::TempDir;

use crate::pptx_meta::{parse_deck_meta, DeckMeta};

pub struct LoadedDeck {
    pub path: PathBuf,
    pub meta: DeckMeta,
    pub images: Vec<egui::ColorImage>,
    pub _tmp_dir: TempDir,
}

fn find_libreoffice() -> Result<&'static str, String> {
    for bin in ["libreoffice", "soffice"] {
        if Command::new(bin)
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            return Ok(bin);
        }
    }
    Err("Не найден LibreOffice (`libreoffice` / `soffice`) для рендера слайдов.".into())
}

pub fn load_pptx(path: &Path) -> Result<LoadedDeck, String> {
    if !path.is_file() {
        return Err(format!("Файл не найден: {}", path.display()));
    }

    let meta = parse_deck_meta(path)?;
    let tmp_dir = TempDir::new().map_err(|e| format!("Ошибка создания temp-каталога: {e}"))?;
    let out_dir = tmp_dir.path();

    let lo = find_libreoffice()?;
    // Isolate user profile so concurrent or existing LibreOffice instances never block headless conversion.
    let profile_dir = out_dir.join("lo_profile");
    let profile_url = format!("file://{}", profile_dir.display());

    let status = Command::new(lo)
        .arg(format!("-env:UserInstallation={profile_url}"))
        .arg("--headless")
        .arg("--norestore")
        .arg("--convert-to")
        .arg("pdf")
        .arg("--outdir")
        .arg(out_dir)
        .arg(path)
        .output()
        .map_err(|e| format!("Ошибка запуска LibreOffice: {e}"))?;

    if !status.status.success() {
        let err = String::from_utf8_lossy(&status.stderr);
        return Err(format!("LibreOffice не смог сконвертировать PPTX: {err}"));
    }

    // Locate generated PDF
    let pdf_path = std::fs::read_dir(out_dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().and_then(|s| s.to_str()) == Some("pdf"))
        .ok_or_else(|| "PDF после конвертации не найден.".to_string())?;

    let prefix = out_dir.join("slide");
    let ppm = Command::new("pdftoppm")
        .arg("-png")
        .arg("-r")
        .arg("180")
        .arg(&pdf_path)
        .arg(&prefix)
        .output()
        .map_err(|e| format!("Ошибка запуска pdftoppm: {e}"))?;

    if !ppm.status.success() {
        let err = String::from_utf8_lossy(&ppm.stderr);
        return Err(format!("pdftoppm завершился с ошибкой: {err}"));
    }

    let mut png_paths: Vec<PathBuf> = std::fs::read_dir(out_dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension().and_then(|s| s.to_str()) == Some("png")
                && p.file_name()
                    .and_then(|s| s.to_str())
                    .map(|s| s.starts_with("slide-"))
                    .unwrap_or(false)
        })
        .collect();

    png_paths.sort_by_key(|p| {
        p.file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.rsplit('-').next())
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(usize::MAX)
    });

    if png_paths.is_empty() {
        return Err("Не удалось получить изображения слайдов.".into());
    }

    let mut images = Vec::with_capacity(png_paths.len());
    for png in png_paths {
        let img = image::open(&png)
            .map_err(|e| format!("Ошибка чтения PNG {}: {e}", png.display()))?
            .to_rgba8();
        let size = [img.width() as usize, img.height() as usize];
        images.push(egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()));
    }

    Ok(LoadedDeck {
        path: path.to_path_buf(),
        meta,
        images,
        _tmp_dir: tmp_dir,
    })
}
