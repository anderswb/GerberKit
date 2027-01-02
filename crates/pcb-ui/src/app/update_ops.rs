//! Non-intrusive background version check, download, SHA-256 verification, and inline Menu Bar UI.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use egui::{Color32, CornerRadius, CursorIcon, RichText, Stroke};
use pcb_update::{
    ApplyOutcome, DownloadProgress, InstallKind, ReleaseInfo, ReleaseVersion, TargetOs,
    UpdateError, apply_downloaded_update, check_for_update, cleanup_staging_dir,
    detect_desktop_install_kind, download_and_verify, fetch_latest_release, now_epoch_secs,
    open_url_in_browser, staging_dir_for_version,
};

use crate::icons::Icon;
use crate::session::PendingBoardAction;
use crate::widgets::{FONT_SIZE_META, secondary_text_color};

use super::GerberKitApp;

const UP_TO_DATE_DISPLAY_SECS: u64 = 4;

/// Inline top-right menu bar update state machine (`docs/AUTO_UPDATE_SPEC.md` §6.2).
pub(super) enum UpdateUiState {
    Idle,
    Checking {
        manual: bool,
    },
    UpToDate {
        since: Instant,
    },
    Available {
        info: ReleaseInfo,
    },
    Downloading {
        pct: Option<u8>,
    },
    Verifying,
    Applying,
    ReadyToApply {
        info: ReleaseInfo,
        downloaded_path: PathBuf,
        staging_dir: PathBuf,
    },
    Failed {
        message: String,
        retry_info: Option<ReleaseInfo>,
    },
}

enum UpdateWorkerEvent {
    CheckFinished {
        manual: bool,
        result: Result<Option<ReleaseInfo>, String>,
    },
    DownloadProgress(DownloadProgress),
    Verifying,
    DownloadVerified {
        info: ReleaseInfo,
        downloaded_path: PathBuf,
        staging_dir: PathBuf,
    },
    Cancelled {
        info: ReleaseInfo,
    },
    Failed {
        message: String,
        retry_info: Option<ReleaseInfo>,
    },
}

/// Runtime state for background update checks and downloads held on [`GerberKitApp`].
pub(super) struct UpdateState {
    pub state: UpdateUiState,
    pub dismissed_this_session: bool,
    pub install_kind: InstallKind,
    pub is_headless: bool,
    rx: Option<Receiver<UpdateWorkerEvent>>,
    cancel_flag: Arc<AtomicBool>,
}

impl UpdateState {
    pub(super) fn new(is_headless: bool) -> Self {
        let install_kind = if is_headless {
            InstallKind::DevBuild
        } else {
            detect_desktop_install_kind()
        };
        Self {
            state: UpdateUiState::Idle,
            dismissed_this_session: false,
            install_kind,
            is_headless,
            rx: None,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(super) fn is_busy(&self) -> bool {
        matches!(
            self.state,
            UpdateUiState::Checking { .. }
                | UpdateUiState::Downloading { .. }
                | UpdateUiState::Verifying
                | UpdateUiState::Applying
                | UpdateUiState::ReadyToApply { .. }
        )
    }
}

impl GerberKitApp {
    /// Initialize startup update state (cache invalidation, cached notice, or throttled check).
    /// Never runs when `is_headless == true` (e.g. `--capture-ui` / `--capture-demos` / tests).
    pub(super) fn init_startup_update_check(&mut self, ctx: &egui::Context) {
        if self.update.is_headless {
            return;
        }
        let Ok(current) = ReleaseVersion::parse(env!("CARGO_PKG_VERSION")) else {
            return;
        };
        if self.config.updates.invalidate_stale_cache(current) {
            let _ = self.config.save();
        }
        if !self.config.updates.check_on_startup {
            return;
        }
        let now = now_epoch_secs();
        if self.config.updates.should_check_on_startup(now) {
            self.start_update_check(false, ctx);
        } else if let Some((ver, url)) = self.config.updates.cached_update(current) {
            self.update.state = UpdateUiState::Available {
                info: ReleaseInfo {
                    version: ver,
                    tag_name: ver.tag_name(),
                    html_url: url,
                    body: String::new(),
                    assets: Vec::new(),
                },
            };
        }
    }

    /// Trigger a background release check (`manual == true` bypasses throttle & clears dismissal).
    pub(super) fn start_update_check(&mut self, manual: bool, ctx: &egui::Context) {
        if self.update.is_headless || self.update.is_busy() {
            return;
        }
        if manual {
            self.update.dismissed_this_session = false;
        }
        self.update.state = UpdateUiState::Checking { manual };
        let (tx, rx) = mpsc::channel();
        self.update.rx = Some(rx);
        let ctx_clone = ctx.clone();

        let spawn_res = std::thread::Builder::new()
            .name("gerberkit-update-check".to_owned())
            .spawn(move || {
                let res = check_for_update(env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string());
                let _ = tx.send(UpdateWorkerEvent::CheckFinished {
                    manual,
                    result: res,
                });
                ctx_clone.request_repaint();
            });
        if let Err(err) = spawn_res {
            self.update.rx = None;
            if manual {
                self.update.state = UpdateUiState::Failed {
                    message: format!("Failed to start update check thread: {err}"),
                    retry_info: None,
                };
            } else {
                self.update.state = UpdateUiState::Idle;
            }
        }
    }

    /// Start downloading and verifying the update asset (or open browser for fallback installs).
    pub(super) fn start_update_download(&mut self, info: ReleaseInfo, ctx: &egui::Context) {
        if self.update.install_kind.is_browser_fallback() {
            if let Err(err) = open_url_in_browser(&info.html_url) {
                self.show_toast(format!("Failed to open browser: {err}"));
            } else {
                self.show_toast(format!("Opened GerberKit {} release page", info.tag_name));
            }
            return;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        self.update.cancel_flag = Arc::clone(&cancel);
        self.update.state = UpdateUiState::Downloading { pct: Some(0) };
        let (tx, rx) = mpsc::channel();
        self.update.rx = Some(rx);
        let install_kind = self.update.install_kind;
        let ctx_clone = ctx.clone();

        let info_for_spawn_err = info.clone();
        let spawn_res = std::thread::Builder::new()
            .name("gerberkit-update-download".to_owned())
            .spawn(move || {
                let current_ver = env!("CARGO_PKG_VERSION");
                let ua = format!("GerberKit/{current_ver}");

                // If `info` came from the startup cache (no assets populated), fetch full metadata first.
                let resolved_info = if info.assets.is_empty() {
                    match fetch_latest_release(current_ver) {
                        Ok(Some(latest)) => latest,
                        Ok(None) => {
                            let _ = tx.send(UpdateWorkerEvent::Failed {
                                message: "No stable release found on GitHub.".to_owned(),
                                retry_info: Some(info),
                            });
                            ctx_clone.request_repaint();
                            return;
                        }
                        Err(err) => {
                            let _ = tx.send(UpdateWorkerEvent::Failed {
                                message: err.to_string(),
                                retry_info: Some(info),
                            });
                            ctx_clone.request_repaint();
                            return;
                        }
                    }
                } else {
                    info
                };

                let Some(asset_name) =
                    install_kind.asset_filename(resolved_info.version, TargetOs::current())
                else {
                    let _ = tx.send(UpdateWorkerEvent::Failed {
                        message: "No matching installer asset for this platform.".to_owned(),
                        retry_info: Some(resolved_info),
                    });
                    ctx_clone.request_repaint();
                    return;
                };

                let staging_dir = staging_dir_for_version(resolved_info.version);

                match download_and_verify(
                    &resolved_info,
                    &asset_name,
                    &staging_dir,
                    &ua,
                    &cancel,
                    |prog| {
                        let _ = tx.send(UpdateWorkerEvent::DownloadProgress(prog));
                        ctx_clone.request_repaint();
                    },
                    || {
                        let _ = tx.send(UpdateWorkerEvent::Verifying);
                        ctx_clone.request_repaint();
                    },
                ) {
                    Ok(downloaded_path) => {
                        let _ = tx.send(UpdateWorkerEvent::DownloadVerified {
                            info: resolved_info,
                            downloaded_path,
                            staging_dir,
                        });
                    }
                    Err(UpdateError::Cancelled) => {
                        let _ = tx.send(UpdateWorkerEvent::Cancelled {
                            info: resolved_info,
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(UpdateWorkerEvent::Failed {
                            message: err.to_string(),
                            retry_info: Some(resolved_info),
                        });
                    }
                }
                ctx_clone.request_repaint();
            });
        if let Err(err) = spawn_res {
            self.update.rx = None;
            self.update.state = UpdateUiState::Failed {
                message: format!("Failed to start update download thread: {err}"),
                retry_info: Some(info_for_spawn_err),
            };
        }
    }

    /// Cancel an active download cleanly.
    pub(super) fn cancel_update_download(&mut self) {
        self.update.cancel_flag.store(true, Ordering::Release);
    }

    /// Revert `ReadyToApply` back to `Available` if the user cancels the Unsaved Changes modal.
    pub(super) fn cancel_pending_apply_update(&mut self) {
        let prev = std::mem::replace(&mut self.update.state, UpdateUiState::Idle);
        if let UpdateUiState::ReadyToApply { info, .. } = prev {
            self.update.state = UpdateUiState::Available { info };
        } else {
            self.update.state = prev;
        }
    }

    /// Execute the verified update after the unsaved-changes guard has cleared.
    pub(super) fn apply_ready_update(&mut self, ctx: &egui::Context) {
        let prev = std::mem::replace(&mut self.update.state, UpdateUiState::Idle);
        let UpdateUiState::ReadyToApply {
            info,
            downloaded_path,
            staging_dir,
        } = prev
        else {
            self.update.state = prev;
            return;
        };

        self.update.state = UpdateUiState::Applying;
        let Ok(exe_path) = std::env::current_exe() else {
            self.update.state = UpdateUiState::Failed {
                message: "Could not determine current executable path.".to_owned(),
                retry_info: Some(info),
            };
            return;
        };

        match apply_downloaded_update(
            self.update.install_kind,
            &downloaded_path,
            &staging_dir,
            &exe_path,
            &info.html_url,
            true,
        ) {
            Ok(ApplyOutcome::Restarting) => {
                self.session.allow_close_confirmed = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Ok(ApplyOutcome::UpdatedInPlace) => {
                self.update.state = UpdateUiState::Idle;
                self.show_toast(format!("Updated to GerberKit {}", info.tag_name));
            }
            Ok(ApplyOutcome::OpenedInstaller(path)) => {
                self.update.state = UpdateUiState::Idle;
                self.show_toast(format!(
                    "Opened verified installer: {}",
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("installer")
                ));
            }
            Ok(ApplyOutcome::OpenBrowserFallback { url, reason }) => {
                let _ = open_url_in_browser(&url);
                self.update.state = UpdateUiState::Idle;
                self.show_toast(reason);
            }
            Err(err) => {
                cleanup_staging_dir(&staging_dir);
                self.update.state = UpdateUiState::Failed {
                    message: err.to_string(),
                    retry_info: Some(info),
                };
            }
        }
    }

    /// Drain background update worker events and expire transient `UpToDate` notices.
    pub(super) fn poll_update_worker(&mut self, ctx: &egui::Context) {
        let mut events = Vec::new();
        let mut disconnect = false;
        if let Some(rx) = &self.update.rx {
            loop {
                match rx.try_recv() {
                    Ok(ev) => events.push(ev),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnect = true;
                        break;
                    }
                }
            }
        }
        if disconnect {
            self.update.rx = None;
        }

        let mut trigger_apply_guard = false;
        for ev in events {
            match ev {
                UpdateWorkerEvent::CheckFinished { manual, result } => {
                    self.update.rx = None;
                    match result {
                        Ok(latest) => {
                            if let Ok(current) = ReleaseVersion::parse(env!("CARGO_PKG_VERSION")) {
                                self.config.updates.record_check_result(
                                    now_epoch_secs(),
                                    current,
                                    latest.as_ref(),
                                );
                                let _ = self.config.save();
                            }
                            if let Some(info) = latest {
                                self.update.state = UpdateUiState::Available { info };
                            } else if manual {
                                self.update.state = UpdateUiState::UpToDate {
                                    since: Instant::now(),
                                };
                            } else {
                                self.update.state = UpdateUiState::Idle;
                            }
                        }
                        Err(msg) => {
                            if manual {
                                self.update.state = UpdateUiState::Failed {
                                    message: msg,
                                    retry_info: None,
                                };
                            } else {
                                // Silent failure on automatic startup checks.
                                self.update.state = UpdateUiState::Idle;
                            }
                        }
                    }
                }
                UpdateWorkerEvent::DownloadProgress(prog) => {
                    if let UpdateUiState::Downloading { pct, .. } = &mut self.update.state {
                        *pct = prog.percent();
                    }
                }
                UpdateWorkerEvent::Verifying => {
                    if matches!(self.update.state, UpdateUiState::Downloading { .. }) {
                        self.update.state = UpdateUiState::Verifying;
                    }
                }
                UpdateWorkerEvent::DownloadVerified {
                    info,
                    downloaded_path,
                    staging_dir,
                } => {
                    self.update.rx = None;
                    self.update.state = UpdateUiState::ReadyToApply {
                        info,
                        downloaded_path,
                        staging_dir,
                    };
                    trigger_apply_guard = true;
                }
                UpdateWorkerEvent::Cancelled { info } => {
                    self.update.rx = None;
                    self.update.state = UpdateUiState::Available { info };
                }
                UpdateWorkerEvent::Failed {
                    message,
                    retry_info,
                } => {
                    self.update.rx = None;
                    self.update.state = UpdateUiState::Failed {
                        message,
                        retry_info,
                    };
                }
            }
        }

        // Recover if a background worker exited unexpectedly without sending a terminal event.
        if disconnect && self.update.is_busy() && !trigger_apply_guard {
            match self.update.state {
                UpdateUiState::Checking { manual: false } => {
                    self.update.state = UpdateUiState::Idle;
                }
                UpdateUiState::Checking { manual: true }
                | UpdateUiState::Downloading { .. }
                | UpdateUiState::Verifying => {
                    self.update.state = UpdateUiState::Failed {
                        message: "Update worker stopped unexpectedly.".to_owned(),
                        retry_info: None,
                    };
                }
                _ => {}
            }
        }

        // Expire transient `UpToDate` notice (runs after draining events so new transitions schedule a repaint).
        if let UpdateUiState::UpToDate { since } = self.update.state {
            if since.elapsed() >= Duration::from_secs(UP_TO_DATE_DISPLAY_SECS) {
                self.update.state = UpdateUiState::Idle;
            } else {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }

        if trigger_apply_guard {
            self.request_board_action(PendingBoardAction::ApplyUpdate, ctx);
        }
    }

    /// Render the compact, non-intrusive inline update pill on the right side of the top Menu Bar.
    pub(super) fn show_menu_bar_update_pill(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.update.dismissed_this_session
            && matches!(self.update.state, UpdateUiState::Available { .. })
        {
            return;
        }
        if matches!(
            self.update.state,
            UpdateUiState::Idle | UpdateUiState::Checking { manual: false }
        ) {
            return;
        }

        let dark = ui.visuals().dark_mode;
        let sec_col = secondary_text_color(dark);
        let accent_col = if dark {
            Color32::from_rgb(100, 175, 255)
        } else {
            Color32::from_rgb(24, 100, 200)
        };
        let warn_col = if dark {
            Color32::from_rgb(255, 195, 80)
        } else {
            Color32::from_rgb(146, 64, 14)
        };
        let pill_fill = if dark {
            Color32::from_rgba_unmultiplied(100, 175, 255, 24)
        } else {
            Color32::from_rgba_unmultiplied(24, 100, 200, 18)
        };
        let pill_stroke = Stroke::new(
            1.0,
            if dark {
                Color32::from_rgba_unmultiplied(100, 175, 255, 90)
            } else {
                Color32::from_rgba_unmultiplied(24, 100, 200, 80)
            },
        );

        let mut click_update: Option<ReleaseInfo> = None;
        let mut click_open_notes: Option<String> = None;
        let mut click_dismiss = false;
        let mut click_cancel = false;
        let mut click_retry: Option<Option<ReleaseInfo>> = None;
        let mut click_clear_failed = false;

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            match &self.update.state {
                UpdateUiState::Idle | UpdateUiState::Checking { manual: false } => {}
                UpdateUiState::Checking { manual: true } => {
                    ui.label(
                        RichText::new("Checking...")
                            .size(FONT_SIZE_META)
                            .color(sec_col),
                    );
                    ui.add(egui::Spinner::new().size(12.0));
                }
                UpdateUiState::UpToDate { .. } => {
                    ui.label(
                        RichText::new("Up to date")
                            .size(FONT_SIZE_META)
                            .color(sec_col),
                    );
                }
                UpdateUiState::Available { info } => {
                    let is_fallback = self.update.install_kind.is_browser_fallback();
                    let btn_label = if is_fallback { "Download" } else { "Update" };
                    let btn_tooltip = if is_fallback {
                        "Open the GitHub Release download page in your browser"
                    } else {
                        "Download, verify SHA-256, and install this update"
                    };

                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("×").size(FONT_SIZE_META).color(sec_col),
                            )
                            .frame(false),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Dismiss for this session")
                        .clicked()
                    {
                        click_dismiss = true;
                    }

                    let action_resp = ui
                        .scope(|ui| {
                            let w = &mut ui.style_mut().visuals.widgets;
                            w.inactive.weak_bg_fill = pill_fill;
                            w.inactive.bg_fill = pill_fill;
                            w.inactive.bg_stroke = pill_stroke;
                            w.hovered.weak_bg_fill = pill_fill.gamma_multiply(1.35);
                            w.hovered.bg_fill = pill_fill.gamma_multiply(1.35);
                            w.hovered.bg_stroke = pill_stroke;
                            w.hovered.expansion = 0.0;
                            w.active.weak_bg_fill = pill_fill.gamma_multiply(1.5);
                            w.active.bg_fill = pill_fill.gamma_multiply(1.5);
                            w.active.bg_stroke = pill_stroke;
                            w.active.expansion = 0.0;

                            ui.add(
                                egui::Button::new(
                                    RichText::new(btn_label)
                                        .size(FONT_SIZE_META)
                                        .strong()
                                        .color(accent_col),
                                )
                                .corner_radius(CornerRadius::same(4)),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(btn_tooltip)
                        })
                        .inner;
                    if action_resp.clicked() {
                        click_update = Some(info.clone());
                    }

                    let ver_tooltip = format!(
                        "GerberKit v{} -> {} available\nClick to view release notes",
                        env!("CARGO_PKG_VERSION"),
                        info.tag_name
                    );
                    let ver_resp = ui
                        .add(
                            egui::Button::new(
                                RichText::new(&info.tag_name)
                                    .size(FONT_SIZE_META)
                                    .strong()
                                    .color(accent_col),
                            )
                            .frame(false),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(ver_tooltip);
                    if ver_resp.clicked() {
                        click_open_notes = Some(info.html_url.clone());
                    }
                    ui.add(Icon::ArrowUpToLine.image(ui.ctx(), 12.0, accent_col));
                }
                UpdateUiState::Downloading { pct } => {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("×").size(FONT_SIZE_META).color(sec_col),
                            )
                            .frame(false),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Cancel download")
                        .clicked()
                    {
                        click_cancel = true;
                    }
                    let label = match pct {
                        Some(p) => format!("Downloading {p}%"),
                        None => "Downloading...".to_owned(),
                    };
                    ui.label(RichText::new(label).size(FONT_SIZE_META).color(sec_col));
                    ui.add(egui::Spinner::new().size(12.0));
                }
                UpdateUiState::Verifying => {
                    ui.label(
                        RichText::new("Verifying...")
                            .size(FONT_SIZE_META)
                            .color(sec_col),
                    );
                    ui.add(egui::Spinner::new().size(12.0));
                }
                UpdateUiState::Applying | UpdateUiState::ReadyToApply { .. } => {
                    ui.label(
                        RichText::new("Updating...")
                            .size(FONT_SIZE_META)
                            .color(sec_col),
                    );
                    ui.add(egui::Spinner::new().size(12.0));
                }
                UpdateUiState::Failed {
                    message,
                    retry_info,
                } => {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("×").size(FONT_SIZE_META).color(sec_col),
                            )
                            .frame(false),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Dismiss")
                        .clicked()
                    {
                        click_clear_failed = true;
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Retry")
                                    .size(FONT_SIZE_META)
                                    .color(accent_col),
                            )
                            .frame(false),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .clicked()
                    {
                        click_retry = Some(retry_info.clone());
                    }
                    ui.label(
                        RichText::new("Update failed")
                            .size(FONT_SIZE_META)
                            .color(warn_col),
                    )
                    .on_hover_text(message);
                }
            }
        });

        if click_dismiss {
            self.update.dismissed_this_session = true;
        }
        if click_cancel {
            self.cancel_update_download();
        }
        if click_clear_failed {
            self.update.state = UpdateUiState::Idle;
        }
        if let Some(url) = click_open_notes
            && let Err(err) = open_url_in_browser(&url)
        {
            self.show_toast(format!("Failed to open browser: {err}"));
        }
        if let Some(info) = click_update {
            self.start_update_download(info, ctx);
        }
        if let Some(maybe_info) = click_retry {
            if let Some(info) = maybe_info {
                self.start_update_download(info, ctx);
            } else {
                self.start_update_check(true, ctx);
            }
        }
    }
}
