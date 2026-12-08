# Editing with the Rushes tools

Use the `rushes` MCP tools (`inventory`, `add_footage`, `transcribe`, `read_transcript`,
`phrase_words`, `silences`, `look`, `plan_cut`, `render`, `check`) to edit the footage folder.
The tools handle all timing and rendering — never run ffmpeg yourself to cut or render the
output, and never modify source takes. Keep scratch files in `edit/work/`.

## Workflow

1. Call `inventory`, then `transcribe`, then `read_transcript` across all takes. If the brief
   asks for outside clips or images, download or build them in `edit/work/` and bring them in
   with `add_footage` (`path`).
2. Call `silences` and inspect long silent stretches with `look` so you keep silent screen
   demos while cutting dead air and window-switching preparation.
3. Plan the cut with `plan_cut` using phrase ids (`from`/`to`, `starts_with`/`ends_with`,
   `cut` to drop repeats or stumbles inside a segment) and time segments for silent demos or
   held images. Use `overlays` for screenshots, charts, or B-roll over speech. Fix warnings.
4. Call `render` with `quality: "preview"`, check its report and inspect key joins with `look`.
5. Call `render` with `quality: "final"` to produce `edit/final.mp4`, and append the strategy
   and decisions to `edit/project.md`.

## Editorial rules

- Keep the best complete attempt of every retake (`{said again}`), never both.
- Drop false starts (`{false start}`), stumbles/restarts (use `cut` inside a segment), and
  talk aimed at the editor. Fillers (`~um~`) and long pauses are trimmed automatically.
- For single-camera talking heads, enable `punch_in: true` and set `punch_in: false` on screen
  shares. For vertical Shorts, set `aspect: "9:16"` and `burn_subtitles: true` (`punchy`).
- Set `clean_voice: false` when background music or app audio should be preserved.
