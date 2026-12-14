//! Installing a newer version from LiveCraft: downloaded and checked away from
//! the window, installed now or at the next start, and never while an output
//! runs, as installing closes LiveCraft.

use super::*;
use crate::install::Progress;
use crate::update::CURRENT;
use std::path::{Path, PathBuf};

/// What installing goes through; the tests put stand-ins in.
#[derive(Clone, Copy)]
pub(super) struct Hooks {
    pub(super) able: fn() -> Result<String, String>,
    pub(super) download: fn(&str, &Progress) -> Result<PathBuf, String>,
    pub(super) check_again: fn(&str) -> Result<PathBuf, String>,
    pub(super) launch: fn(&Path) -> Result<(), String>,
    pub(super) forget_older: fn(&str),
}

impl Hooks {
    pub(super) fn real() -> Self {
        Self {
            able: crate::install::able,
            download: crate::install::download,
            check_again: crate::install::check_again,
            launch: crate::install::launch,
            forget_older: crate::install::forget_older,
        }
    }

    /// Interface tests and check pictures install nothing.
    pub(super) fn none() -> Self {
        Self {
            able: || Err("test".into()),
            download: |_, _| Err("test".into()),
            check_again: |_| Err("test".into()),
            launch: |_| Err("test".into()),
            forget_older: |_| {},
        }
    }
}

#[derive(Clone, Default)]
pub(super) enum Installing {
    #[default]
    Idle,
    Downloading {
        version: String,
        now: bool,
        progress: Arc<Progress>,
    },
    /// Downloaded and checked, to install once the person says so.
    Ready {
        version: String,
        path: PathBuf,
    },
    /// The installer kept from an earlier run, being checked again at start.
    Starting {
        version: String,
    },
    Failed(String),
}

pub(super) struct Installer {
    pub(super) hooks: Hooks,
    pub(super) state: Installing,
    pub(super) window_open: bool,
    /// Whether this copy can replace itself; None until known.
    able: Arc<Mutex<Option<Result<String, String>>>>,
    asked_able: bool,
    answer: Arc<Mutex<Option<Result<PathBuf, String>>>>,
    /// Whether a version kept for the next start may install at this one:
    /// a real start, without a project to open.
    pub(super) at_start: bool,
}

impl Installer {
    pub(super) fn new(hooks: Hooks, at_start: bool) -> Self {
        Self {
            hooks,
            state: Installing::Idle,
            window_open: false,
            able: Arc::new(Mutex::new(None)),
            asked_able: false,
            answer: Arc::new(Mutex::new(None)),
            at_start,
        }
    }

    pub(super) fn able(&self) -> Option<Result<String, String>> {
        self.able.lock().unwrap().clone()
    }

    fn can(&self) -> bool {
        matches!(self.able(), Some(Ok(_)))
    }

    fn run(&self, job: impl FnOnce() -> Result<PathBuf, String> + Send + 'static) {
        let answer = self.answer.clone();
        std::thread::spawn(move || {
            let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
                .unwrap_or_else(|_| Err(t!("install.stopped").into()));
            *answer.lock().unwrap() = Some(got);
        });
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1_000_000.0)
}

impl App {
    /// Whether anything goes out of LiveCraft, which installing would cut.
    pub(super) fn outputs_running(&self) -> bool {
        let e = &self.engine;
        e.is_recording()
            || e.is_streaming()
            || e.is_multi()
            || e.is_srt()
            || e.is_net()
            || e.is_replay()
            || self.windows_on.iter().any(|&on| on)
    }

    /// Only the window that holds the session installs: it is the one that
    /// keeps the choice, and the one the person is working in.
    fn holds_session(&self) -> bool {
        self.second.is_none() && !self.not_saving
    }

    pub(super) fn can_install(&self) -> bool {
        self.holds_session() && self.installer.can()
    }

    pub(super) fn open_installer(&mut self) {
        if matches!(self.installer.state, Installing::Failed(_)) {
            self.installer.state = Installing::Idle;
        }
        self.installer.window_open = true;
    }

    /// Runs every frame: learns whether this copy can install, installs at
    /// start what was kept for it, and takes what a download answered.
    pub(super) fn follow_install(&mut self, ctx: &egui::Context) {
        let hooks = self.installer.hooks;
        if !self.installer.asked_able {
            self.installer.asked_able = true;
            let able = self.installer.able.clone();
            std::thread::spawn(move || {
                (hooks.forget_older)(CURRENT);
                let got = std::panic::catch_unwind(hooks.able)
                    .unwrap_or_else(|_| Err(t!("install.stopped").into()));
                *able.lock().unwrap() = Some(got);
            });
        }
        self.install_kept(hooks);
        let answer = self.installer.answer.lock().unwrap().take();
        let Some(answer) = answer else { return };
        match (std::mem::take(&mut self.installer.state), answer) {
            (Installing::Downloading { version, now: false, .. }, Ok(_)) => {
                self.saved.updates.pending = Some(version.clone());
                self.installer.window_open = false;
                self.say(t!("update.next_start", version = version));
            }
            (
                Installing::Downloading { version, now: true, .. } | Installing::Starting { version },
                Ok(path),
            ) => {
                self.installer.state = Installing::Ready { version, path };
                self.install_now(ctx);
            }
            (Installing::Downloading { progress, .. }, Err(_)) if progress.cancel.load(Ordering::Relaxed) => {
            }
            (Installing::Starting { .. }, Err(e)) => {
                self.saved.updates.pending = None;
                self.say(t!("update.install_failed", error = e));
            }
            (_, Err(e)) => self.installer.state = Installing::Failed(e),
            (state, Ok(_)) => self.installer.state = state,
        }
    }

    /// A version kept for this start is checked again, then installed.
    fn install_kept(&mut self, hooks: Hooks) {
        if !self.installer.at_start {
            return;
        }
        let Some(able) = self.installer.able() else { return };
        self.installer.at_start = false;
        let Some(version) = self.saved.updates.pending_for(CURRENT) else {
            self.saved.updates.pending = None;
            return;
        };
        if able.is_err() || !self.holds_session() {
            return;
        }
        self.say_held(t!("update.installing", version = version));
        self.installer.state = Installing::Starting { version: version.clone() };
        self.installer.run(move || (hooks.check_again)(&version));
    }

    fn start_download(&mut self, version: String, now: bool) {
        let progress = Arc::new(Progress::default());
        self.installer.state =
            Installing::Downloading { version: version.clone(), now, progress: progress.clone() };
        let download = self.installer.hooks.download;
        self.installer.run(move || download(&version, &progress));
    }

    /// Hands over to the installer, then closes: the session is saved on the
    /// way out, and the installer starts LiveCraft again once done.
    fn install_now(&mut self, ctx: &egui::Context) {
        let Installing::Ready { path, .. } = &self.installer.state else { return };
        if self.outputs_running() {
            return;
        }
        match (self.installer.hooks.launch)(path) {
            Ok(()) => {
                self.saved.updates.pending = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.installer.state = Installing::Failed(e),
        }
    }

    pub(super) fn installer_window(&mut self, ctx: &egui::Context) {
        if !self.installer.window_open {
            return;
        }
        let mut open = true;
        egui::Window::new(t!("update.window_title"))
            .id(egui::Id::unique("Mettre à jour LiveCraft"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_max_width(460.0);
                self.installer_body(ui, ctx);
            });
        if !open {
            self.close_installer();
        }
    }

    /// A download goes on with the window closed: only Cancel stops it.
    fn close_installer(&mut self) {
        self.installer.window_open = false;
        if matches!(self.installer.state, Installing::Failed(_)) {
            self.installer.state = Installing::Idle;
        }
    }

    fn installer_body(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let busy = self.outputs_running();
        match self.installer.state.clone() {
            Installing::Idle => {
                let Some(release) = self.saved.updates.newer(CURRENT) else {
                    self.installer.window_open = false;
                    return;
                };
                ui.label(t!("update.window_found", version = release.version, current = CURRENT));
                if ui.link(t!("update.open_page")).clicked() {
                    (self.open_in_browser)(&release.page);
                }
                ui.label(RichText::new(t!("update.restarts")).small().color(DIM));
                self.busy_line(ui, busy);
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!busy, egui::Button::new(t!("update.install_now"))).clicked() {
                        self.start_download(release.version.clone(), true);
                    }
                    if ui.button(t!("update.install_next_start")).clicked() {
                        self.start_download(release.version.clone(), false);
                    }
                    if ui.button(t!("update.skip_version")).clicked() {
                        self.saved.updates.dismissed = release.version.clone();
                        self.saved.updates.pending = None;
                        self.installer.window_open = false;
                    }
                    if ui.button(t!("update.later")).clicked() {
                        self.installer.window_open = false;
                    }
                });
            }
            Installing::Downloading { version, progress, .. } => {
                ui.label(t!("update.downloading", version = version));
                let (done, total) =
                    (progress.done.load(Ordering::Relaxed), progress.total.load(Ordering::Relaxed));
                let bar = if total > 0 {
                    let text = t!("update.progress", done = megabytes(done), total = megabytes(total));
                    egui::ProgressBar::new(done as f32 / total as f32).text(text)
                } else {
                    egui::ProgressBar::new(0.0)
                        .text(t!("update.progress_unknown", done = megabytes(done)))
                        .animate(true)
                };
                ui.add(bar);
                ctx.request_repaint_after(Duration::from_millis(100));
                if ui.button(t!("update.cancel")).clicked() {
                    progress.cancel.store(true, Ordering::Relaxed);
                }
            }
            Installing::Ready { version, .. } => {
                ui.label(t!("update.ready", version = version));
                ui.label(RichText::new(t!("update.restarts")).small().color(DIM));
                self.busy_line(ui, busy);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy, egui::Button::new(t!("update.install_now"))).clicked() {
                        self.install_now(ctx);
                    }
                    if ui.button(t!("update.later")).clicked() {
                        self.installer.window_open = false;
                    }
                });
            }
            Installing::Starting { version } => {
                ui.label(t!("update.installing", version = version));
            }
            Installing::Failed(e) => {
                ui.label(RichText::new(t!("update.install_failed", error = e)).color(ORANGE));
                if let Some(release) = self.saved.updates.newer(CURRENT)
                    && ui.link(t!("update.open_page")).clicked()
                {
                    (self.open_in_browser)(&release.page);
                }
                if ui.button(t!("update.close")).clicked() {
                    self.close_installer();
                }
            }
        }
    }

    fn busy_line(&self, ui: &mut egui::Ui, busy: bool) {
        if busy {
            ui.label(RichText::new(t!("update.outputs_running")).color(ORANGE));
        }
    }

    /// Settings, About: what installing from LiveCraft can do here.
    pub(super) fn about_install(&mut self, ui: &mut egui::Ui) {
        if let Some(version) = self.saved.updates.pending_for(CURRENT) {
            ui.horizontal_wrapped(|ui| {
                ui.label(t!("update.pending", version = version));
                if ui.link(t!("update.pending_cancel")).clicked() {
                    self.saved.updates.pending = None;
                }
            });
        }
        match self.installer.able() {
            Some(Ok(_)) if self.holds_session() && self.saved.updates.newer(CURRENT).is_some() => {
                if ui.button(t!("update.install")).clicked() {
                    self.open_installer();
                }
            }
            Some(Err(reason)) => {
                ui.label(RichText::new(t!("update.install_unavailable", reason = reason)).small().color(DIM));
            }
            _ => {}
        }
    }
}
