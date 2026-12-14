//! Keep drafts in their chat while files are saved and converted off the UI thread.
use super::*;
use egui::DroppedFile;
use prism_core::api::Workspace as Api;
use prism_core::{
    attachments::{self, words, Status},
    workspace::Workspace,
};
use std::io::Read;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;

// An abandoned conversion can finish after its chip or its window is gone.
// Transferring the path to the holder disarms this guard.
struct Saved {
    path: String,
    size: u64,
    ws: Option<Workspace>,
    /// The workspace on another computer that holds the staged file (a remote chat).
    host: Option<Arc<dyn Api>>,
}
impl Drop for Saved {
    fn drop(&mut self) {
        // Discarding waits for a running conversion to stop: never on the UI thread.
        if let Some(ws) = self.ws.take() {
            let path = std::mem::take(&mut self.path);
            std::thread::spawn(move || attachments::discard(&ws, &path));
        } else if let Some(host) = self.host.take() {
            let path = std::mem::take(&mut self.path);
            std::thread::spawn(move || host.discard_upload(&path));
        }
    }
}
pub(super) struct Draft {
    source: DroppedFile,
    state: State,
}
enum State {
    Saving(Receiver<Result<Saved, String>>),
    Done(Saved),
    Failed(String),
}

fn name(f: &DroppedFile) -> String {
    f.path
        .as_deref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| f.name.clone())
}
/// What the person dropped or picked, read at most one byte past the limit.
fn read(f: &DroppedFile) -> anyhow::Result<Vec<u8>> {
    if let Some(path) = &f.path {
        let mut bytes = Vec::new();
        let file = std::fs::File::open(path)?;
        anyhow::ensure!(file.metadata()?.is_file(), "invalid file");
        file.take(attachments::MAX as u64 + 1)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    } else {
        Ok(f.bytes.as_deref().unwrap_or_default().to_vec())
    }
}
fn save(ws: &Workspace, f: &DroppedFile) -> anyhow::Result<Saved> {
    let data = read(f)?;
    Ok(Saved {
        path: attachments::stage(ws, &name(f), &data)?,
        size: data.len() as u64,
        ws: Some(ws.clone()),
        host: None,
    })
}
/// Stage the file on the other computer: its bytes go over the connection and the host says
/// where it kept them.
fn save_remote(host: &Arc<dyn Api>, f: &DroppedFile) -> anyhow::Result<Saved> {
    let data = read(f)?;
    anyhow::ensure!(!data.is_empty(), words("attach_empty"));
    anyhow::ensure!(data.len() <= attachments::MAX, words("attach_large"));
    Ok(Saved {
        path: host.stage_upload(&name(f), &data)?,
        size: data.len() as u64,
        ws: None,
        host: Some(host.clone()),
    })
}

impl Draft {
    pub(super) fn restored(path: String, size: u64, ws: Option<Workspace>) -> Self {
        Self {
            source: DroppedFile {
                name: path.rsplit('/').next().unwrap_or_default().into(),
                ..Default::default()
            },
            state: State::Done(Saved {
                path,
                size,
                ws,
                host: None,
            }),
        }
    }
    fn start_remote(host: Arc<dyn Api>, source: DroppedFile, ctx: egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        let file = source.clone();
        std::thread::spawn(move || {
            let _ = tx.send(save_remote(&host, &file).map_err(|e| attachments::failure(&e)));
            ctx.request_repaint();
        });
        Self {
            source,
            state: State::Saving(rx),
        }
    }
    fn start(ws: Workspace, source: DroppedFile, ctx: egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        let file = source.clone();
        std::thread::spawn(move || {
            let _ = tx.send(save(&ws, &file).map_err(|e| attachments::failure(&e)));
            ctx.request_repaint();
        });
        Self {
            source,
            state: State::Saving(rx),
        }
    }
    pub(super) fn path(&self) -> Option<&str> {
        if let State::Done(saved) = &self.state {
            Some(&saved.path)
        } else {
            None
        }
    }
    /// The conversion of a saved draft, while this window converts it.
    fn conversion(&self) -> Option<attachments::Status> {
        match &self.state {
            State::Done(Saved {
                path, ws: Some(ws), ..
            }) => attachments::status(ws, path),
            _ => None,
        }
    }
    fn converting(&self) -> bool {
        matches!(
            self.conversion(),
            Some(attachments::Status::Converting { .. })
        )
    }
    /// Stop the conversion (Stop while a message waits for it).
    fn cancel(&self) {
        if let State::Done(Saved {
            path, ws: Some(ws), ..
        }) = &self.state
        {
            attachments::cancel(ws, path);
        }
    }
    pub(super) fn into_path(self) -> Option<String> {
        if let State::Done(mut saved) = self.state {
            saved.ws = None;
            saved.host = None;
            Some(std::mem::take(&mut saved.path))
        } else {
            None
        }
    }
    fn chip(&mut self, ui: &mut Ui, retry: &mut Option<DroppedFile>, waiting: bool) -> bool {
        self.poll();
        let file = name(&self.source);
        let t = *theme::current(ui.ctx());
        let extension = file
            .rsplit_once('.')
            .map_or(String::new(), |(_, ext)| ext.to_ascii_lowercase());
        match extension.as_str() {
            "png" | "gif" | "jpg" | "jpeg" | "webp" => {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.), Sense::hover());
                let at = |x, y| rect.min + Vec2::new(x, y);
                let stroke = egui::Stroke::new(1.3, t.text_secondary);
                ui.painter()
                    .rect_stroke(rect.shrink(1.), 2, stroke, egui::StrokeKind::Inside);
                ui.painter()
                    .circle_filled(at(6., 6.), 1.5, t.text_secondary);
                ui.painter().line(
                    vec![
                        at(3., 12.),
                        at(7., 9.),
                        at(9., 11.),
                        at(12., 7.),
                        at(14., 10.),
                    ],
                    stroke,
                );
            }
            _ => {
                let icon = match extension.as_str() {
                    "csv" | "xlsx" => Icon::Runs,
                    "rs" | "js" | "py" => Icon::Terminal,
                    "docx" => Icon::Memory,
                    "pptx" => Icon::Dashboard,
                    _ => Icon::File,
                };
                icons::icon_colored(ui, icon, 16., t.text_secondary);
            }
        }
        ui.label(RichText::new(fmt::clip(&file, 36)).size(12.))
            .on_hover_text(&file);
        let conversion = self.conversion();
        match &self.state {
            State::Done(_) if matches!(conversion, Some(Status::Converting { .. })) => {
                let mut text = attachments::status_words(conversion.as_ref().unwrap());
                if waiting {
                    text = format!("{text} · {}", words("attach_sends_when_done"));
                }
                chip_icon(ui, Some(Icon::Running), &text, &t.running);
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(200));
            }
            State::Done(_) if matches!(conversion, Some(Status::Failed { .. })) => {
                let reason = attachments::status_words(conversion.as_ref().unwrap());
                chip_icon(ui, Some(Icon::Error), &reason, &t.error);
            }
            State::Done(saved) => {
                if let Some(Status::Ready { note }) = &conversion {
                    if !note.is_empty() {
                        ui.label(RichText::new(note).size(12.).color(t.text_secondary));
                    }
                }
                let size = &saved.size;
                let size = if *size < 1024 {
                    format!("{size} B")
                } else if *size < 1048576 {
                    format!("{} KB", size.div_ceil(1024))
                } else {
                    format!("{:.1} MB", *size as f64 / 1048576.)
                };
                ui.label(RichText::new(size).size(12.).color(t.text_secondary));
            }
            State::Saving(_) => {
                chip_icon(ui, Some(Icon::Running), &words("attach_saving"), &t.running)
            }
            State::Failed(error) => {
                chip_icon(ui, Some(Icon::Error), error, &t.error);
                if quiet_button(ui, &words("attach_retry")).clicked() {
                    *retry = Some(self.source.clone());
                    return true;
                }
            }
        }
        let r = quiet_button(ui, "×");
        accessible_name(ui.ctx(), &r, &label("attach_remove", &file));
        r.clicked()
    }

    fn poll(&mut self) {
        if let State::Saving(rx) = &self.state {
            self.state = match rx.try_recv() {
                Ok(Ok(saved)) => State::Done(saved),
                Ok(Err(e)) => State::Failed(e),
                Err(TryRecvError::Empty) => return,
                Err(_) => State::Failed(words("attach_failed")),
            };
        }
    }
}

pub(super) fn label(key: &str, file: &str) -> String {
    prism_core::templates::message(None, key, &[("name", file)])
}

impl App {
    fn attach(&mut self, ctx: &egui::Context, files: Vec<DroppedFile>) {
        if files.is_empty() {
            return;
        }
        if let Some(host) = self.api().filter(|a| a.is_remote()) {
            for file in files {
                self.chat
                    .files
                    .push(Draft::start_remote(host.clone(), file, ctx.clone()));
            }
            self.chat.focus_input = true;
            return;
        }
        let Some(ws) = self.ws().cloned() else {
            return self.chat.notice(words("attach_failed"), true);
        };
        for file in files {
            self.chat
                .files
                .push(Draft::start(ws.clone(), file, ctx.clone()));
        }
        self.chat.focus_input = true;
    }
    pub(super) fn file_buttons(&mut self, ui: &mut Ui) {
        if quiet_button(ui, &words("attach_paste")).clicked() {
            let files = (self.cfg.paste_files)();
            if files.is_empty() {
                self.chat.notice(words("attach_clipboard"), true);
            }
            self.attach(ui.ctx(), files);
        }
        if quiet_button(ui, &words("attach_button"))
            .on_hover_text(format!("{}  Ctrl+O", words("attach_limits")))
            .clicked()
        {
            self.pick_attachments();
        }
    }

    pub(crate) fn pick_attachments(&mut self) {
        self.run_picker(self.cfg.pick_files.clone(), Msg::FilesPicked);
    }

    pub(crate) fn attach_selection(&mut self, ctx: &egui::Context, paths: Vec<std::path::PathBuf>) {
        if paths.is_empty() {
            return self.chat.notice(words("attach_picker_missing"), true);
        }
        let files = paths
            .into_iter()
            .map(|path| DroppedFile {
                path: Some(path),
                ..Default::default()
            })
            .collect();
        self.attach(ctx, files);
    }
    pub(super) fn file_input(&mut self, ui: &mut Ui, focused: bool) {
        let dropped = ui.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
        self.attach(ui.ctx(), dropped);
        // winit consumes the paste key-down, even when a file list has no
        // text. In that case only V-up reaches us, possibly after Ctrl-up.
        // Pair ordinary V presses and text pastes with their releases too.
        let mut paste = false;
        ui.input(|i| {
            for event in &i.events {
                match event {
                    egui::Event::Paste(_) => {
                        self.chat.v_handled = true;
                        paste = true;
                    }
                    egui::Event::Key {
                        key: egui::Key::V,
                        pressed,
                        modifiers,
                        ..
                    } => {
                        if *pressed {
                            self.chat.v_handled = true;
                            paste |= modifiers.command || modifiers.ctrl;
                        } else {
                            paste |= !std::mem::take(&mut self.chat.v_handled);
                        }
                    }
                    _ => {}
                }
            }
        });
        if focused && paste {
            let files = (self.cfg.paste_files)();
            if !files.is_empty() {
                ui.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Paste(_))));
                self.attach(ui.ctx(), files);
            }
        }
        if self.chat.files.is_empty() {
            return;
        }
        let mut retry = None;
        let waiting = self.chat.send_waiting;
        egui::ScrollArea::horizontal()
            .id_salt("draft-files")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    self.chat.files.retain_mut(|d| {
                        let mut remove = false;
                        egui::Frame::group(ui.style())
                            .inner_margin(4)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| remove = d.chip(ui, &mut retry, waiting));
                            });
                        !remove
                    });
                });
            });
        if let Some(file) = retry {
            self.attach(ui.ctx(), vec![file]);
        }
    }
    /// A message waits for its files' conversions (the chips say so) and goes when they end.
    pub(super) fn send_when_converted(&mut self) {
        if self.chat.send_waiting && !self.chat.files.iter().any(Draft::converting) {
            self.chat.send_waiting = false;
            self.submit_chat();
        }
    }
    /// Stop the conversions a waiting message holds for; the message stays in the box.
    pub(crate) fn stop_waiting(&mut self) -> bool {
        if !std::mem::take(&mut self.chat.send_waiting) {
            return false;
        }
        self.chat.files.iter().for_each(Draft::cancel);
        true
    }
    pub(super) fn files_ready(&mut self) -> bool {
        if self.chat.files.iter().all(|f| f.path().is_some()) {
            if self.chat.files.iter().any(Draft::converting) {
                self.chat.send_waiting = true;
                return false;
            }
            return true;
        }
        let failed = self
            .chat
            .files
            .iter()
            .any(|d| matches!(d.state, State::Failed(_)));
        self.chat.notice(
            words(if failed { "attach_fix" } else { "attach_wait" }),
            true,
        );
        false
    }
}
