//! Copying local material into the footage folder as a take.

use std::fs;
use std::path::Path;

use crate::error::{EditError, Result};
use crate::probe::{probe, probe_image};
use crate::project::{FOOTAGE_EXTENSIONS, IMAGE_EXTENSIONS, MediaKind, media_kind};

const STAGING: &str = ".rushes-import";

pub fn copy_in(footage_dir: &Path, source: &Path, name: Option<&str>) -> Result<String> {
    let meta = fs::metadata(source).map_err(|error| EditError::invalid(format!("{}: {error}", source.display())))?;
    if !meta.is_file() {
        return Err(EditError::invalid(format!("{} is not a file", source.display())));
    }
    let file_name = source.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
    if media_kind(&file_name).is_none() {
        return Err(EditError::invalid(format!(
            "{file_name} is neither footage ({}) nor an image ({}): convert it first",
            FOOTAGE_EXTENSIONS.join(", "),
            IMAGE_EXTENSIONS.join(", ")
        )));
    }
    if source.parent().and_then(|dir| fs::canonicalize(dir).ok()) == fs::canonicalize(footage_dir).ok() {
        return Ok(file_name);
    }
    let staging = footage_dir.join(STAGING);
    fs::create_dir_all(&staging)?;
    let staged = staging.join(&file_name);
    let result = fs::copy(source, &staged)
        .map_err(EditError::from)
        .and_then(|_| readable(&staged, &file_name))
        .and_then(|()| place(footage_dir, &staged, &target_name(&file_name, name)));
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    let _ = fs::remove_dir(&staging);
    result
}

fn readable(path: &Path, file_name: &str) -> Result<()> {
    let media = match media_kind(file_name) {
        Some(MediaKind::Image) => probe_image(path)?,
        _ => probe(path)?,
    };
    if media.video.is_none() && media.audio.is_empty() {
        return Err(EditError::invalid(format!("{file_name} has neither picture nor sound")));
    }
    Ok(())
}

fn target_name(file_name: &str, name: Option<&str>) -> String {
    let extension = Path::new(file_name).extension().and_then(|e| e.to_str()).unwrap_or_default();
    let stem = name
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|n| Path::new(n).file_stem().and_then(|s| s.to_str()).unwrap_or(n))
        .unwrap_or_else(|| Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or(file_name));
    let stem: String = stem.chars().map(|c| if c == '/' || c == '\\' || c.is_control() { '_' } else { c }).collect();
    let stem = stem.trim_start_matches('.');
    format!("{}.{extension}", if stem.is_empty() { "insert" } else { stem })
}

fn place(footage_dir: &Path, staged: &Path, name: &str) -> Result<String> {
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let extension = path.extension().and_then(|e| e.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    for n in 1.. {
        let candidate = if n == 1 { name.to_owned() } else { format!("{stem} ({n}){extension}") };
        let target = footage_dir.join(&candidate);
        if !target.exists() {
            fs::rename(staged, &target)?;
            return Ok(candidate);
        }
    }
    unreachable!()
}
