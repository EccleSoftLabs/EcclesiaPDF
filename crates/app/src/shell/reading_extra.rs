//! Reading Phase 5 UI integrations:
//! - R.16 Reflow (Liquid Mode) view & typography
//! - R.22 Bionic Reading toggle & strength controls
//! - R.24 Two-column auto-detect & column-scroll stepping
//! - R.27 SyncTeX forward/inverse search & editor preset settings
//! - R.29 Extra document formats viewer (DjVu, CHM, CBZ, CBR)
//! - R.30 Open URL with progressive download dialog

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use ecclesia_core::formats_extra::{
    ChmDocument, ComicArchive, DjVuDocument, ExtraDocument, ExtraFormat,
};
use ecclesia_core::remote::{RemoteStreamCache, UreqTransport};
use ecclesia_features::read::columns::{ColumnScrollNavigator, ColumnScrollTarget, detect_columns};
use ecclesia_features::reflow::bionic::BionicMode;
use ecclesia_features::reflow::{ReflowBlock, ReflowPage, ReflowTheme};
use ecclesia_features::synctex::{EditorPreset, SyncTexIndex};
use ecclesia_mupdf::PageRect;
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use crate::bookmarks::field;
use crate::editing::show_message;
use crate::list_dialog::{card, list_dialog};
use crate::settings;
use crate::settings_window::{segment_of, segmented};
use crate::tabs::{Tone, action_button};

/// `settings.toml` keys for Bionic Reading & SyncTeX editor presets.
pub(crate) const BIONIC_ENABLED: &str = "bionic_reading";
pub(crate) const BIONIC_STRENGTH: &str = "bionic_strength";
pub(crate) const SYNCTEX_PRESET: &str = "synctex_editor_preset";
pub(crate) const SYNCTEX_CUSTOM_CMD: &str = "synctex_custom_command";

/// Per-pane Phase 5 reading state.
#[derive(Clone, Copy)]
pub(crate) struct ReadingExtraState {
    reflow_open: Signal<bool>,
    bionic_on: Signal<bool>,
    bionic_strength: Signal<f32>,
    reflow_theme_idx: Signal<u8>,
    reflow_font_pt: Signal<f32>,
    synctex_open: Signal<bool>,
    remote_open: Signal<bool>,
    extra_open: Signal<bool>,
    extra_path: Stored<Option<PathBuf>>,
    col_nav: Stored<Option<(usize, ColumnScrollNavigator)>>,
}

impl ReadingExtraState {
    pub(crate) fn new() -> Self {
        let bionic = settings::shared().flag(BIONIC_ENABLED).unwrap_or(false);
        let strength = settings::shared()
            .number(BIONIC_STRENGTH)
            .map_or(0.45, |v| (v as f32).clamp(0.25, 0.7));
        Self {
            reflow_open: signal(false),
            bionic_on: signal(bionic),
            bionic_strength: signal(strength),
            reflow_theme_idx: signal(0),
            reflow_font_pt: signal(14.0),
            synctex_open: signal(false),
            remote_open: signal(false),
            extra_open: signal(false),
            extra_path: stored(None),
            col_nav: stored(None),
        }
    }

    pub(crate) fn any_dialog_open(self) -> bool {
        self.reflow_open.get()
            || self.synctex_open.get()
            || self.remote_open.get()
            || self.extra_open.get()
    }

    pub(crate) fn is_reflow_open(self) -> bool {
        self.reflow_open.get()
    }
    pub(crate) fn is_bionic_on(self) -> bool {
        self.bionic_on.get()
    }
    pub(crate) fn is_synctex_open(self) -> bool {
        self.synctex_open.get()
    }
    pub(crate) fn is_remote_open(self) -> bool {
        self.remote_open.get()
    }
    pub(crate) fn is_extra_open(self) -> bool {
        self.extra_open.get()
    }

    pub(crate) fn toggle_reflow(self) {
        self.reflow_open.update(|v| *v = !*v);
    }

    pub(crate) fn toggle_bionic(self) {
        let next = !untracked(|| self.bionic_on.get());
        self.bionic_on.set(next);
        settings::mutate(|s| s.set_flag(BIONIC_ENABLED, Some(next)));
        if next {
            self.reflow_open.set(true);
        }
    }

    pub(crate) fn open_synctex(self) {
        self.synctex_open.set(true);
    }
    pub(crate) fn open_remote(self) {
        self.remote_open.set(true);
    }

    pub(crate) fn open_extra_file(self, path: PathBuf) {
        self.extra_path.with(|slot| *slot = Some(path));
        self.extra_open.set(true);
    }

    /// Steps down through detected two-column layout on `path` at `page` (plan R.24).
    pub(crate) fn step_two_column_scroll(
        self,
        path: Option<PathBuf>,
        page: usize,
        go_to: impl Fn(usize),
    ) {
        let Some(doc_path) = path else {
            return;
        };
        let target = self.col_nav.with(|slot| {
            let needs_init = !matches!(slot, Some((p, _)) if *p == page);
            if needs_init {
                let Ok(doc) = ecclesia_mupdf::Document::open(&doc_path) else {
                    return None;
                };
                let Ok(p) = doc.load_page(page) else {
                    return None;
                };
                let bounds = p.bounds().unwrap_or(PageRect {
                    x0: 0.0,
                    y0: 0.0,
                    x1: 612.0,
                    y1: 792.0,
                });
                let Ok(text) = p.text(None) else {
                    return None;
                };
                let analysis = detect_columns(&text.layout(), bounds);
                let nav = ColumnScrollNavigator::new(analysis.layout, bounds.height() * 0.45);
                *slot = Some((page, nav));
            }
            slot.as_mut().map(|(_, nav)| nav.step_down(140.0))
        });

        match target {
            Some(ColumnScrollTarget::AdvanceToNextPage) => go_to(page + 1),
            Some(ColumnScrollTarget::JumpToNextColumn { column, .. }) => {
                show_message(
                    t!("reading.columns.title"),
                    t!("reading.columns.jumped", column = column + 1),
                );
            }
            Some(ColumnScrollTarget::ScrollInColumn { .. }) | None => {}
        }
    }
}

/// Reflow (Liquid Mode) & Bionic Reading modal dialog (plans R.16, R.22).
pub(crate) fn reflow_dialog(
    state: ReadingExtraState,
    path: Option<PathBuf>,
    page: usize,
) -> impl IntoElement {
    let close = move || state.reflow_open.set(false);
    let blocks_sig = signal(Vec::<ReflowBlock>::new());

    if let Some(ref p) = path {
        let resolved = crate::expdf::resolve_open_path(p);
        if let Ok(doc) = ecclesia_mupdf::Document::open(&resolved)
            && let Ok(pg) = doc.load_page(page)
            && let Ok(stext) = pg.text(None)
        {
            let bounds = pg.bounds().unwrap_or(PageRect {
                x0: 0.0,
                y0: 0.0,
                x1: 612.0,
                y1: 792.0,
            });
            let extracted = ReflowPage::extract(page, &stext.layout(), bounds, &[]);
            blocks_sig.set(extracted.blocks);
        }
    }

    let body = view()
        .w(px(640.0))
        .p_4()
        .gap_3()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    text(move || t!("command.reflow_mode"))
                        .flex_1()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().popover_foreground),
                )
                .child(segment_of(
                    move || t!("command.bionic_reading"),
                    move || state.bionic_on.get(),
                    move || state.toggle_bionic(),
                ))
                .child(action_button(
                    "reading.reflow.smaller",
                    Tone::Plain,
                    move || {
                        state
                            .reflow_font_pt
                            .update(|sz| *sz = (*sz - 1.0).max(10.0))
                    },
                ))
                .child(action_button(
                    "reading.reflow.larger",
                    Tone::Plain,
                    move || {
                        state
                            .reflow_font_pt
                            .update(|sz| *sz = (*sz + 1.0).min(26.0))
                    },
                )),
        )
        .child(
            segmented()
                .child(segment_of(
                    move || t!("reading.reflow.light"),
                    move || state.reflow_theme_idx.get() == 0,
                    move || state.reflow_theme_idx.set(0),
                ))
                .child(segment_of(
                    move || t!("reading.reflow.sepia"),
                    move || state.reflow_theme_idx.get() == 1,
                    move || state.reflow_theme_idx.set(1),
                ))
                .child(segment_of(
                    move || t!("reading.reflow.dark"),
                    move || state.reflow_theme_idx.get() == 2,
                    move || state.reflow_theme_idx.set(2),
                )),
        )
        .child(
            crate::scroll_bar::popup_scroll(dynamic(move || {
                let font_sz = state.reflow_font_pt.get();
                let bionic = if state.bionic_on.get() {
                    BionicMode::On {
                        strength: state.bionic_strength.get(),
                    }
                } else {
                    BionicMode::Off
                };
                let reflow_theme = match state.reflow_theme_idx.get() {
                    1 => ReflowTheme::Sepia,
                    2 => ReflowTheme::Dark,
                    _ => ReflowTheme::Light,
                };
                let (bg_hex, fg_hex) = reflow_theme.css_colors();
                let bg_u32 =
                    u32::from_str_radix(bg_hex.trim_start_matches('#'), 16).unwrap_or(0xFFFFFF);
                let fg_u32 =
                    u32::from_str_radix(fg_hex.trim_start_matches('#'), 16).unwrap_or(0x1A1A1A);
                let list = blocks_sig.get();
                if list.is_empty() {
                    return view().p_3().child(
                        text(move || t!("reading.reflow.empty"))
                            .text_size(px(12.0))
                            .text_color(move || theme().muted_foreground),
                    );
                }
                let fg = Hsla::from(rgb(fg_u32));
                list.into_iter().fold(
                    view()
                        .p_4()
                        .gap_2()
                        .rounded(px(8.0))
                        .bg(Hsla::from(rgb(bg_u32))),
                    |col, blk| {
                        let plain = blk.plain_text.trim();
                        if plain.is_empty() {
                            return col;
                        }
                        match bionic {
                            BionicMode::On { strength } => {
                                col.child(render_bionic_paragraph(plain, strength, font_sz, fg))
                            }
                            BionicMode::Off => col.child(
                                text(plain.to_owned()).text_size(px(font_sz)).text_color(fg),
                            ),
                        }
                    },
                )
            }))
            .max_h(px(340.0)),
        )
        .child(
            view()
                .flex_row()
                .justify_end()
                .child(crate::shell::primary_button("ink_tools.done", close)),
        );
    list_dialog(t!("command.reflow_mode"), close, card(body))
}

/// Splits each whitespace-delimited word into its bold fixation prefix and normal remainder.
fn bionic_word_spans(input: &str, strength: f32) -> Vec<(String, String)> {
    let ratio = strength.clamp(0.25, 0.7);
    input
        .split_whitespace()
        .map(|w| {
            let chars: Vec<char> = w.chars().collect();
            let prefix_len = ((chars.len() as f32 * ratio).ceil() as usize).clamp(1, chars.len());
            let head: String = chars[..prefix_len].iter().collect();
            let tail: String = chars[prefix_len..].iter().collect();
            (head, tail)
        })
        .collect()
}

/// Renders a paragraph as native NSH rich text with bold fixation prefixes and normal suffixes.
fn render_bionic_paragraph(input: &str, strength: f32, font_sz: f32, fg: Hsla) -> Text {
    let mut para = text("").text_size(px(font_sz)).text_color(fg);
    for (idx, (head, tail)) in bionic_word_spans(input, strength).into_iter().enumerate() {
        if idx > 0 {
            para = para.child(
                text(" ")
                    .text_size(px(font_sz))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(fg),
            );
        }
        para = para.child(
            text(head)
                .text_size(px(font_sz))
                .font_weight(FontWeight::BOLD)
                .text_color(fg),
        );
        if !tail.is_empty() {
            para = para.child(
                text(tail)
                    .text_size(px(font_sz))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(fg),
            );
        }
    }
    para
}

/// Configured SyncTeX editor preset from `settings.toml` (R.27).
pub(crate) fn configured_editor_preset() -> EditorPreset {
    let live = settings::shared();
    match live.text(SYNCTEX_PRESET) {
        Some("vim") => EditorPreset::Vim,
        Some("emacs") => EditorPreset::Emacs,
        Some("texstudio") => EditorPreset::TexStudio,
        Some("custom") => {
            let cmd = live
                .text(SYNCTEX_CUSTOM_CMD)
                .unwrap_or("code --goto \"%f:%l\"");
            EditorPreset::Custom(cmd.to_owned())
        }
        _ => EditorPreset::VsCode,
    }
}

/// SyncTeX Forward & Inverse Search dialog (plan R.27).
pub(crate) fn synctex_dialog(
    state: ReadingExtraState,
    pdf_path: Option<PathBuf>,
    current_page: usize,
    go_to: impl Fn(usize) + Copy + 'static,
) -> impl IntoElement {
    let close = move || state.synctex_open.set(false);
    let tex_file = signal(String::new());
    let line_num = signal("1".to_owned());
    let result_msg = signal(String::new());

    let run_forward = {
        let p = pdf_path.clone();
        move || {
            let Some(ref pdf) = p else {
                return;
            };
            let line = untracked(|| line_num.get())
                .trim()
                .parse::<u32>()
                .unwrap_or(1);
            let src = PathBuf::from(untracked(|| tex_file.get()).trim());
            match SyncTexIndex::open_for_pdf(pdf)
                .and_then(|idx| idx.forward_search(&src, line, None))
            {
                Ok(hit) => {
                    result_msg.set(t!("reading.synctex.forward_ok", page = hit.page + 1));
                    close();
                    go_to(hit.page);
                }
                Err(err) => result_msg.set(err.to_string()),
            }
        }
    };

    let run_inverse = {
        let p = pdf_path.clone();
        move || {
            let Some(ref pdf) = p else {
                return;
            };
            let pt = ecclesia_mupdf::PagePoint { x: 100.0, y: 120.0 };
            match SyncTexIndex::open_for_pdf(pdf)
                .and_then(|idx| idx.inverse_search(current_page, pt))
            {
                Ok(hit) => {
                    let preset = configured_editor_preset();
                    let cmd = preset
                        .format_command(&hit.file, hit.line)
                        .unwrap_or_else(|e| e.to_string());
                    result_msg.set(format!("{}:{} -> {cmd}", hit.file.display(), hit.line));
                }
                Err(err) => result_msg.set(err.to_string()),
            }
        }
    };

    let body = view()
        .w(px(520.0))
        .p_4()
        .gap_3()
        .child(
            text(move || t!("command.synctex"))
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().popover_foreground),
        )
        .child(
            field(input().value(move || tex_file.get()))
                .on_change(move |s: &str| tex_file.set(s.to_owned()))
                .placeholder(t!("reading.synctex.file_placeholder"))
                .label(t!("reading.synctex.file_placeholder"))
                .auto_focus(true),
        )
        .child(
            field(input().value(move || line_num.get()))
                .on_change(move |s: &str| line_num.set(s.to_owned()))
                .placeholder(t!("reading.synctex.line_placeholder"))
                .label(t!("reading.synctex.line_placeholder")),
        )
        .child(dynamic(move || {
            let msg = result_msg.get();
            if msg.is_empty() {
                view()
            } else {
                view().child(
                    text(msg)
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                )
            }
        }))
        .child(
            view()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(action_button("ink_tools.done", Tone::Plain, close))
                .child(action_button(
                    "reading.synctex.inverse",
                    Tone::Plain,
                    run_inverse,
                ))
                .child(crate::shell::primary_button(
                    "reading.synctex.forward",
                    run_forward,
                )),
        );
    list_dialog(t!("command.synctex"), close, card(body))
}

/// Extracts a safe single-segment filename from a remote PDF URL.
fn sanitized_download_filename(url: &str) -> String {
    let without_frag = url.split('#').next().unwrap_or(url);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    let candidate = without_query.rsplit('/').next().map_or("", str::trim);
    let cleaned: String = candidate
        .chars()
        .map(|c| {
            if "<>:\"/\\|?*".contains(c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.');
    if cleaned.is_empty() || cleaned == ".." {
        "remote.pdf".to_owned()
    } else {
        cleaned.to_owned()
    }
}

/// Resolves a unique destination path inside `downloads_dir` for `filename`, appending ` (2)`,
/// ` (3)`, ... before the extension whenever an earlier download already occupies that name.
fn unique_download_path(downloads_dir: &Path, filename: &str) -> PathBuf {
    let initial = downloads_dir.join(filename);
    if !initial.exists() {
        return initial;
    }
    let file_path = Path::new(filename);
    let stem = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("remote");
    let ext = file_path.extension().and_then(|e| e.to_str());
    for idx in 2_u64..=100_000 {
        let candidate_name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({idx}).{e}"),
            _ => format!("{stem} ({idx})"),
        };
        let candidate = downloads_dir.join(candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }
    initial
}

/// Open URL with progressive download dialog (plan R.30).
pub(crate) fn open_url_dialog(
    state: ReadingExtraState,
    open_path: impl Fn(PathBuf) + Copy + 'static,
) -> impl IntoElement {
    let close = move || state.remote_open.set(false);
    let url = signal(String::new());
    let progress_text = signal(String::new());
    let busy = signal(false);

    let start_download = move || {
        let raw = untracked(|| url.get());
        let trimmed = raw.trim().to_owned();
        if trimmed.is_empty() || untracked(|| busy.get()) {
            return;
        }
        if let Err(err) = crate::network_guard::check_outbound_allowed_shared(&trimmed) {
            progress_text.set(err);
            return;
        }
        busy.set(true);
        progress_text.set(t!("reading.url.connecting"));

        let downloaded_bytes = Arc::new(AtomicU64::new(0));
        let running = Arc::new(AtomicBool::new(true));

        let bytes_for_poll = Arc::clone(&downloaded_bytes);
        let running_for_poll = Arc::clone(&running);
        spawn(async move {
            while running_for_poll.load(Ordering::Acquire) {
                let current = bytes_for_poll.load(Ordering::Relaxed);
                if current > 0
                    && progress_text
                        .try_set(t!("reading.url.progress", bytes = current))
                        .is_err()
                {
                    break;
                }
                let _ = blocking(|| std::thread::sleep(Duration::from_millis(120))).await;
            }
        });

        let bytes_for_worker = Arc::clone(&downloaded_bytes);
        let running_for_worker = Arc::clone(&running);
        spawn(async move {
            let res = blocking(move || -> Result<PathBuf, String> {
                let downloads_dir = settings::folder()
                    .unwrap_or_else(|| std::env::temp_dir().join("ecclesiapdf-downloads"))
                    .join("downloads");
                let filename = sanitized_download_filename(&trimmed);
                let dest = unique_download_path(&downloads_dir, &filename);
                let mut cache =
                    RemoteStreamCache::new(&trimmed, UreqTransport).map_err(|e| e.to_string())?;
                cache
                    .save_copy(&dest, |prog| {
                        bytes_for_worker.store(prog.downloaded_bytes, Ordering::Relaxed);
                    })
                    .map_err(|e| e.to_string())?;
                Ok(dest)
            })
            .await;
            running_for_worker.store(false, Ordering::Release);
            let _ = busy.try_set(false);
            match res {
                Ok(Ok(dest)) => {
                    close();
                    open_path(dest);
                }
                Ok(Err(err)) => {
                    let _ = progress_text.try_set(err);
                }
                Err(err) => {
                    let _ = progress_text.try_set(err.to_string());
                }
            }
        });
    };

    let body = view()
        .w(px(500.0))
        .p_4()
        .gap_3()
        .child(
            text(move || t!("command.open_url"))
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().popover_foreground),
        )
        .child(
            field(input().value(move || url.get()))
                .on_change(move |s: &str| url.set(s.to_owned()))
                .placeholder(t!("reading.url.placeholder"))
                .label(t!("reading.url.placeholder"))
                .auto_focus(true),
        )
        .child(dynamic(move || {
            let p = progress_text.get();
            if p.is_empty() {
                view()
            } else {
                view().child(
                    text(p)
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                )
            }
        }))
        .child(
            view()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(action_button("text_edit.cancel", Tone::Plain, close))
                .child(crate::shell::primary_button(
                    "reading.url.open",
                    start_download,
                )),
        );
    list_dialog(t!("command.open_url"), close, card(body))
}

/// Extra format document viewer (DjVu, CHM, CBZ, CBR) (plan R.29).
pub(crate) fn extra_format_dialog(state: ReadingExtraState) -> impl IntoElement {
    let close = move || state.extra_open.set(false);
    let page_idx = signal(0_usize);
    let status = signal(String::new());
    let doc_text = signal(String::new());
    let page_total = signal(0_usize);
    let outline_titles = signal(Vec::<String>::new());

    let load_page =
        move |path: &Path, page: usize| {
            let Ok(bytes) = fs::read(path) else {
                status.set(t!("reading.extra.read_error"));
                return;
            };
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase());
            let Some(fmt) = ExtraFormat::detect(&bytes, ext.as_deref()) else {
                status.set(t!("reading.extra.unsupported"));
                return;
            };
            let parsed: Result<Box<dyn ExtraDocument>, _> =
                match fmt {
                    ExtraFormat::DjVu => DjVuDocument::from_bytes(&bytes)
                        .map(|d| Box::new(d) as Box<dyn ExtraDocument>),
                    ExtraFormat::Chm => ChmDocument::from_bytes(&bytes)
                        .map(|d| Box::new(d) as Box<dyn ExtraDocument>),
                    ExtraFormat::Cbz => ComicArchive::from_cbz_bytes(&bytes)
                        .map(|d| Box::new(d) as Box<dyn ExtraDocument>),
                    ExtraFormat::Cbr => ComicArchive::from_cbr_bytes(&bytes)
                        .map(|d| Box::new(d) as Box<dyn ExtraDocument>),
                };
            match parsed {
                Ok(doc) => {
                    let count = doc.page_count();
                    page_total.set(count);
                    let clamped = page.min(count.saturating_sub(1));
                    page_idx.set(clamped);
                    outline_titles.set(doc.outline().into_iter().map(|i| i.title).collect());
                    match doc.page_text(clamped) {
                        Ok(Some(txt)) => doc_text.set(txt),
                        Ok(None) => doc_text.set(t!(
                            "reading.extra.image_page",
                            page = clamped + 1,
                            count = count
                        )),
                        Err(err) => doc_text.set(err.to_string()),
                    }
                    status.set(format!(
                        "{} | {}/{}",
                        fmt.extension().to_uppercase(),
                        clamped + 1,
                        count
                    ));
                }
                Err(err) => status.set(err.to_string()),
            }
        };

    if let Some(p) = state.extra_path.with(|p| p.clone()) {
        load_page(&p, untracked(|| page_idx.get()));
    }

    let choose_file = move || {
        let answer = file_dialog()
            .title(t!("command.extra_formats"))
            .filter(FileFilter::new(
                t!("command.extra_formats"),
                ["djvu", "djv", "chm", "cbz", "cbr"],
            ))
            .open_file();
        spawn(async move {
            if let Ok(Some(p)) = answer.await {
                state.extra_path.with(|slot| *slot = Some(p.clone()));
                load_page(&p, 0);
            }
        });
    };

    let prev = move || {
        if let Some(p) = state.extra_path.with(|p| p.clone()) {
            let next = untracked(|| page_idx.get()).saturating_sub(1);
            load_page(&p, next);
        }
    };

    let next = move || {
        if let Some(p) = state.extra_path.with(|p| p.clone()) {
            let cur = untracked(|| page_idx.get());
            let total = untracked(|| page_total.get());
            let target = (cur + 1).min(total.saturating_sub(1));
            load_page(&p, target);
        }
    };

    let body = view()
        .w(px(600.0))
        .p_4()
        .gap_3()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    text(move || t!("command.extra_formats"))
                        .flex_1()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || theme().popover_foreground),
                )
                .child(action_button(
                    "reading.extra.choose",
                    Tone::Plain,
                    choose_file,
                )),
        )
        .child(
            text(move || status.get())
                .text_size(px(12.0))
                .text_color(move || theme().muted_foreground),
        )
        .child(
            crate::scroll_bar::popup_scroll(
                text(move || doc_text.get())
                    .text_size(px(13.0))
                    .text_color(move || theme().foreground),
            )
            .max_h(px(280.0)),
        )
        .child(
            view()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(action_button("reading.extra.prev", Tone::Plain, prev))
                .child(action_button("reading.extra.next", Tone::Plain, next))
                .child(crate::shell::primary_button("ink_tools.done", close)),
        );
    list_dialog(t!("command.extra_formats"), close, card(body))
}

/// Helper verifying whether `path` is one of R.29's extra containers (`djvu`, `chm`, `cbr`).
pub(crate) fn is_extra_non_mupdf_container(path: &Path) -> bool {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    matches!(ext.as_deref(), Some("djvu" | "djv" | "chm" | "cbr"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bionic_formatting_highlights_word_prefixes() {
        let spans = bionic_word_spans("Reading speed matters", 0.5);
        assert_eq!(
            spans,
            vec![
                ("Read".to_owned(), "ing".to_owned()),
                ("spe".to_owned(), "ed".to_owned()),
                ("matt".to_owned(), "ers".to_owned()),
            ]
        );
        for (head, tail) in &spans {
            assert!(!head.contains('*') && !tail.contains('*'));
        }
    }

    #[test]
    fn extra_container_detection_identifies_djvu_chm_cbr() {
        assert!(is_extra_non_mupdf_container(Path::new("book.djvu")));
        assert!(is_extra_non_mupdf_container(Path::new("manual.chm")));
        assert!(is_extra_non_mupdf_container(Path::new("issue.cbr")));
        assert!(!is_extra_non_mupdf_container(Path::new("paper.pdf")));
    }

    #[test]
    fn download_filename_sanitizes_and_disambiguates_collisions() {
        assert_eq!(
            sanitized_download_filename("https://example.org/papers/doc.pdf?dl=1#page=2"),
            "doc.pdf"
        );
        assert_eq!(
            sanitized_download_filename("https://example.org/"),
            "remote.pdf"
        );
        assert_eq!(
            sanitized_download_filename("https://example.org/.."),
            "remote.pdf"
        );

        let dir = std::env::temp_dir().join(format!("ecclesia_url_dl_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp downloads dir");

        let first = unique_download_path(&dir, "doc.pdf");
        assert_eq!(first, dir.join("doc.pdf"));
        fs::write(&first, b"%PDF-1.4").expect("write first");

        let second = unique_download_path(&dir, "doc.pdf");
        assert_eq!(second, dir.join("doc (2).pdf"));
        fs::write(&second, b"%PDF-1.4").expect("write second");

        let third = unique_download_path(&dir, "doc.pdf");
        assert_eq!(third, dir.join("doc (3).pdf"));

        let _ = fs::remove_dir_all(&dir);
    }
}
