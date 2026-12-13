//! Variable-height lists. The clip rect also works inside an expanded activity
//! or a patch, where only part of the enclosing scroll area may be visible.
use egui::Ui;

// Count work in this frame, including any extra layout passes egui asks for.
#[cfg(test)]
thread_local! {
    pub(super) static ROWS_DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Default)]
struct Heights {
    // Start of each row, followed by the total height.
    offsets: Vec<f32>,
}

pub(super) fn show(
    ui: &mut Ui,
    salt: impl egui::AsIdSalt,
    count: usize,
    estimate: f32,
    mut draw: impl FnMut(&mut Ui, usize),
) {
    let id = ui.id().with(salt);
    let mut heights = ui
        .data_mut(|d| d.remove_temp::<Heights>(id))
        .unwrap_or_default();
    let offsets = &mut heights.offsets;
    // Retain estimates across resizes (including the scrollbar appearing).
    // Visible rows are always measured again at their actual width.
    offsets.truncate(count + 1);
    while offsets.len() <= count {
        offsets.push(offsets.last().map_or(0., |y| y + estimate));
    }

    let top = ui.cursor().top();
    let clip = ui.clip_rect();
    let first = offsets
        .partition_point(|y| top + y <= clip.top())
        .saturating_sub(1);
    ui.add_space(offsets[first]);
    ui.skip_ahead_auto_ids(first);
    let mut end = first;
    let mut delta = 0.;
    while end < count && ui.cursor().top() < clip.bottom() {
        #[cfg(test)]
        ROWS_DRAWN.set(ROWS_DRAWN.get() + 1);
        ui.push_id((id, end), |ui| draw(ui, end));
        end += 1;
        let measured = ui.cursor().top() - top;
        delta = measured - offsets[end];
        offsets[end] = measured;
    }
    if delta != 0. {
        for y in &mut offsets[end + 1..] {
            *y += delta;
        }
        ui.ctx().request_repaint();
    }
    ui.add_space(offsets[count] - offsets[end]);
    ui.data_mut(|d| d.insert_temp(id, heights));
}
