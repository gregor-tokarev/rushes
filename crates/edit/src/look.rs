//! Contact sheets of frames + waveform so the agent can see the footage or render.

use std::path::Path;

use crate::error::{EditError, Result};
use crate::tool;

const COLUMNS: usize = 4;
const TILE_WIDTH: u32 = 320;
const TILE_HEIGHT: u32 = 180;
const WAVE_HEIGHT: u32 = 100;
const MAX_FRAMES: usize = 16;

pub struct Sheet {
    pub png: Vec<u8>,
    pub times: Vec<f64>,
}

pub fn sheet(file: &Path, start: f64, end: f64, frames: usize, has_audio: bool) -> Result<Sheet> {
    if end.partial_cmp(&start) != Some(std::cmp::Ordering::Greater) {
        return Err(EditError::invalid(format!("look: end {end:.2} must come after start {start:.2}")));
    }
    let frames = frames.clamp(1, MAX_FRAMES);
    let span = end - start;
    let rows = frames.div_ceil(COLUMNS);
    let columns = frames.min(COLUMNS);
    let times: Vec<f64> = (0..frames).map(|i| start + span * i as f64 / frames as f64).collect();
    let width = TILE_WIDTH * columns as u32;
    let tiles = format!(
        "[0:v]fps={frames}/{span:.6}:start_time=0,scale={TILE_WIDTH}:{TILE_HEIGHT}:force_original_aspect_ratio=decrease,pad={TILE_WIDTH}:{TILE_HEIGHT}:(ow-iw)/2:(oh-ih)/2,tile={columns}x{rows}[t]"
    );
    let graph = if has_audio {
        format!("{tiles};[0:a:0]aformat=channel_layouts=mono,showwavespic=s={width}x{WAVE_HEIGHT}:colors=0x9fd3ff:scale=sqrt[w];[t][w]vstack[out]")
    } else {
        tiles.replace("[t]", "[out]")
    };
    let png = tool::run(
        &tool::ffmpeg()?,
        [
            "-nostdin".as_ref(),
            "-v".as_ref(),
            "error".as_ref(),
            "-ss".as_ref(),
            tool::secs(start).as_ref(),
            "-t".as_ref(),
            tool::secs(span).as_ref(),
            "-i".as_ref(),
            file.as_os_str(),
            "-filter_complex".as_ref(),
            graph.as_ref(),
            "-map".as_ref(),
            "[out]".as_ref(),
            "-frames:v".as_ref(),
            "1".as_ref(),
            "-f".as_ref(),
            "image2pipe".as_ref(),
            "-vcodec".as_ref(),
            "png".as_ref(),
            "-".as_ref(),
        ],
    )?;
    Ok(Sheet { png, times })
}

pub fn image(file: &Path) -> Result<Vec<u8>> {
    tool::run(
        &tool::ffmpeg()?,
        [
            "-nostdin".as_ref(),
            "-v".as_ref(),
            "error".as_ref(),
            "-i".as_ref(),
            file.as_os_str(),
            "-vf".as_ref(),
            "scale=960:540:force_original_aspect_ratio=decrease".as_ref(),
            "-frames:v".as_ref(),
            "1".as_ref(),
            "-f".as_ref(),
            "image2pipe".as_ref(),
            "-vcodec".as_ref(),
            "png".as_ref(),
            "-".as_ref(),
        ],
    )
}
