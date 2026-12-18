use gpui_kit::component::input::{EditorState, RopeExt as _};
use gpui_kit::{App, Entity, Pixels, point, px};

const RESIZE_CORRECTION_FRAMES: u8 = 4;
const JUMP_CORRECTION_FRAMES: u8 = 8;
const RESTORE_TOLERANCE_PX: f32 = 0.5;

#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollAnchor {
    row: usize,
    offset: f32,
    viewport_top: Pixels,
    size: f32,
    steps_left: u8,
}

impl ScrollAnchor {
    pub(crate) fn capture(editor: &EditorState, size: f32) -> Option<Self> {
        let line_height = editor.line_height()?;
        let viewport_top = editor.input_bounds().top() - editor.text_bounds()?.top();
        let (row, top, _) = laid_out_rows(editor).find(|&(_, _, bottom)| bottom > viewport_top)?;
        Some(Self {
            row,
            offset: (top - viewport_top) / line_height,
            viewport_top,
            size,
            steps_left: RESIZE_CORRECTION_FRAMES,
        })
    }

    pub(crate) fn row(&self) -> usize {
        self.row
    }

    pub(crate) fn lines(&self) -> f32 {
        self.offset
    }

    pub(crate) fn to_row(row: usize, lines: f32, size: f32) -> Self {
        Self {
            row,
            offset: lines,
            viewport_top: px(0.),
            size,
            steps_left: JUMP_CORRECTION_FRAMES,
        }
    }

    pub(crate) fn estimate(
        self,
        editor: &Entity<EditorState>,
        laid_out_size: f32,
        size: f32,
        cx: &mut App,
    ) -> Self {
        let state = editor.read(cx);
        let laid_out = state
            .line_height()
            .zip(laid_out_rows(state).find(|&(row, _, _)| row == self.row));
        let viewport_top = match laid_out {
            Some((line_height, (_, top, _))) => {
                (top - line_height * self.offset) * (size / laid_out_size)
            }
            None => self.viewport_top * (size / self.size),
        };
        editor.update(cx, |editor, cx| {
            let x = editor.scroll_offset().x;
            editor.set_scroll_offset(point(x, -viewport_top.max(px(0.))), cx);
        });
        Self {
            steps_left: RESIZE_CORRECTION_FRAMES,
            ..self
        }
    }

    pub(crate) fn restore(self, editor: &Entity<EditorState>, cx: &mut App) -> Option<Self> {
        let state = editor.read(cx);
        let (Some(line_height), Some(text_bounds)) = (state.line_height(), state.text_bounds())
        else {
            return Some(self);
        };
        let viewport_top = state.input_bounds().top() - text_bounds.top();
        let rows: Vec<_> = laid_out_rows(state).collect();
        let (&(first_row, first_top, _), &(last_row, last_top, _)) = (rows.first()?, rows.last()?);
        let (top, found) = match rows.iter().find(|&&(row, _, _)| row == self.row) {
            Some(&(_, top, _)) => (top, true),
            None => {
                let per_row = if last_row > first_row {
                    (last_top - first_top) / (last_row - first_row) as f32
                } else {
                    line_height
                };
                let top = if self.row < first_row {
                    first_top - per_row * (first_row - self.row) as f32
                } else {
                    last_top + per_row * (self.row - last_row) as f32
                };
                (top, false)
            }
        };
        let target = (top - line_height * self.offset).max(px(0.));
        if found && (target - viewport_top).abs() <= px(RESTORE_TOLERANCE_PX) {
            return None;
        }
        let x = state.scroll_offset().x;
        let editor = editor.clone();
        // EXTERNAL(gpui): defer entity updates out of paint so the new scroll offset applies on the next layout.
        cx.defer(move |cx| {
            editor.update(cx, |editor, cx| {
                editor.set_scroll_offset(point(x, -target), cx);
            });
        });
        (self.steps_left > 1).then_some(Self {
            steps_left: self.steps_left - 1,
            ..self
        })
    }
}

pub(crate) fn laid_out_rows(
    editor: &EditorState,
) -> impl Iterator<Item = (usize, Pixels, Pixels)> + '_ {
    let text = editor.text();
    let origin = editor.text_bounds().map(|bounds| bounds.top());
    origin
        .zip(editor.visible_row_range())
        .into_iter()
        .flat_map(move |(origin, rows)| {
            rows.filter_map(move |row| {
                let range = text.line_start_offset(row)..text.line_end_offset(row);
                let bounds = editor.range_to_bounds(&range)?;
                Some((row, bounds.top() - origin, bounds.bottom() - origin))
            })
        })
}
