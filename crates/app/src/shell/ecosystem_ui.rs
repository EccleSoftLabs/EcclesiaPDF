//! Phase 8 & 9 Ecosystem, Tablet Scanner, Spatial Excerpt Board, Knowledge Graph, Sync & Share,
//! and Sandbox Limits UI
//! (`O.21`, `X.1`–`X.4`, `F.14`, `Y.1`–`Y.3`, `W.13`, `K.22`, `K.23`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use ecclesia_core::anchor::new_id;
use ecclesia_core::export_doc::PdfPaperSize;
#[cfg(test)]
use ecclesia_core::sandbox::{PlatformSandboxKind, SandboxAttachment, SecurityLimits, TokenState};
use ecclesia_features::camera_scan::{
    CleanupPreset, KeystoneTarget, RawImage, ScanPdfOptions, ScanPixelFormat, ScanSource,
    build_scanned_pdf, detect_document_quads,
};
use ecclesia_features::canvas_board::evidence::{
    export_evidence_chains_markdown, query_evidence_chains, validate_evidence_dag,
};
use ecclesia_features::canvas_board::export::{
    export_board_markdown, export_board_outline, export_board_png_summary, export_board_svg,
    export_exboard_zip, import_exboard_zip,
};
use ecclesia_features::canvas_board::{
    ArgumentRole, BoardCard, BoardConnector, BoardRect, CanvasBoard, CardKind, ConnectorKind,
    DocumentAnchor,
};
use ecclesia_features::graph::layout::LayoutConfig;
use ecclesia_features::graph::query::{GraphFilter, OrphanVisibility, filter_graph};
use ecclesia_features::graph::{DocumentGraphInput, GraphNodeKind, KnowledgeGraph};
use ecclesia_features::notes::Notes;
use ecclesia_features::sync::bundle::{
    BundleNote, BundleVerification, ShareBundle, pack_exbundle, unpack_exbundle,
};
use ecclesia_features::sync::crdt::HlcTimestamp;
use ecclesia_features::sync::folder::{
    DevicePathMap, FolderSync, PayloadSecurity, export_workspaces_to_sync,
    import_workspaces_from_sync,
};
use ecclesia_features::sync::settings::{TargetOs, materialize_for_os, sanitize_local_settings};
use ecclesia_mupdf::{Background, Matrix};
use ecclesia_store::library::{LibraryFilter, list_items};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::ai_ui::{labeled_field, pill_button, status_caption};
use crate::library as app_library;
use crate::list_dialog::{card, list_dialog};
use crate::panes::Panes;
use crate::settings::{self, Live, write_atomically};
use crate::settings_window::{segment_owned, segmented};
use crate::workspaces::Workspaces;

/// Which Phase 8/9 dialog is currently active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum EcoDialog {
    /// No Phase 8/9 dialog open.
    #[default]
    None,
    /// `O.21` Document camera scan import & perspective cleanup.
    CameraScan,
    /// `X.1`–`X.4` Infinite canvas excerpt board & evidence chains.
    ExcerptBoard,
    /// `F.14` Library knowledge graph view.
    KnowledgeGraph,
    /// `Y.1`–`Y.3`, `W.13` Folder sync, portable settings & `.exbundle` sharing.
    SyncAndShare,
    /// `Y.4` Live encrypted co-editing relay.
    LiveRelay,
    /// `G.14`, `G.15` Live classroom broadcast & quick polls.
    Classroom,
    /// `E.5` Sandboxed plugins & capability permissions manager.
    Plugins,
}

/// Active tab in the Sync & Share hub (`Y.1`–`Y.3`, `W.13`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SyncTab {
    /// `Y.1` & `W.13` CRDT folder & workspace sync.
    #[default]
    FolderSync,
    /// `Y.2` OS-portable settings sanitizer/exporter.
    PortableSettings,
    /// `Y.3` SHA-256 verified `.exbundle` package export/import.
    ShareBundle,
}

/// Lazily allocated reactive state backing Phase 8 & 9 ecosystem dialogs.
/// Heavy domain engines (`CanvasBoard`, `KnowledgeGraph`) remain `None` until opened.
#[derive(Clone, Copy)]
struct EcosystemInner {
    status: Signal<String>,
    // O.21 Camera Scan
    scan_paths: Stored<Vec<PathBuf>>,
    scan_cleanup: Signal<CleanupPreset>,
    scan_paper: Signal<PdfPaperSize>,
    scan_rev: Signal<u64>,
    // X.1-X.4 Excerpt Board
    board: Stored<Option<CanvasBoard>>,
    board_rev: Signal<u64>,
    board_excerpt_title: Signal<String>,
    board_excerpt_text: Signal<String>,
    board_role: Signal<ArgumentRole>,
    board_conn_kind: Signal<ConnectorKind>,
    board_group_title: Signal<String>,
    // F.14 Knowledge Graph
    graph: Stored<Option<KnowledgeGraph>>,
    graph_rev: Signal<u64>,
    graph_kind: Signal<Option<GraphNodeKind>>,
    graph_search: Signal<String>,
    graph_hide_orphans: Signal<bool>,
    // Y.1-Y.3 & W.13 Sync / Share
    sync_tab: Signal<SyncTab>,
    sync_folder: Signal<String>,
    sync_device_id: Signal<String>,
    sync_target_os: Signal<TargetOs>,
}

impl EcosystemInner {
    fn new() -> Self {
        Self {
            status: signal(String::new()),
            scan_paths: stored(Vec::new()),
            scan_cleanup: signal(CleanupPreset::DocumentColor),
            scan_paper: signal(PdfPaperSize::A4),
            scan_rev: signal(0),
            board: stored(None),
            board_rev: signal(0),
            board_excerpt_title: signal(String::new()),
            board_excerpt_text: signal(String::new()),
            board_role: signal(ArgumentRole::Claim),
            board_conn_kind: signal(ConnectorKind::Supports),
            board_group_title: signal("Core Argument".to_owned()),
            graph: stored(None),
            graph_rev: signal(0),
            graph_kind: signal(None),
            graph_search: signal(String::new()),
            graph_hide_orphans: signal(false),
            sync_tab: signal(SyncTab::FolderSync),
            sync_folder: signal(String::new()),
            sync_device_id: signal("desktop-1".to_owned()),
            sync_target_os: signal(current_target_os()),
        }
    }

    fn with_board<R>(self, f: impl FnOnce(&mut CanvasBoard) -> R) -> R {
        self.board.with(|slot| {
            f(slot.get_or_insert_with(|| CanvasBoard::new("board-1", "Research Canvas")))
        })
    }

    fn with_graph<R>(self, f: impl FnOnce(&mut KnowledgeGraph) -> R) -> R {
        self.graph
            .with(|slot| f(slot.get_or_insert_with(KnowledgeGraph::new)))
    }
}

/// Reactive state container for Phase 8 & 9 ecosystem dialogs.
/// Allocates only the active-dialog signal at startup; all inner signals and engines wait until first open.
#[derive(Clone, Copy)]
pub(crate) struct EcosystemUiState {
    owner: Owner,
    active_dialog: Signal<EcoDialog>,
    inner: Stored<Option<EcosystemInner>>,
}

impl EcosystemUiState {
    /// Initializes lightweight Phase 8 & 9 visibility state with zero feature allocations at startup.
    pub(crate) fn new() -> Self {
        Self {
            owner: Owner::current(),
            active_dialog: signal(EcoDialog::None),
            inner: stored(None),
        }
    }

    fn ensure_initialized(self) -> EcosystemInner {
        self.inner
            .with(|slot| *slot.get_or_insert_with(|| self.owner.run(EcosystemInner::new)))
    }

    /// Whether any Phase 8/9 modal hides the native page canvas.
    pub(crate) fn any_dialog_open(self) -> bool {
        self.active_dialog.get() != EcoDialog::None
    }

    /// Closes any active Phase 8/9 modal.
    pub(crate) fn close(self) {
        self.active_dialog.set(EcoDialog::None);
    }

    /// Opens `dialog`, lazily initializing state and refreshing graph/session data from `panes`.
    ///
    /// Unfinished placeholder dialogs (`LiveRelay`, `Classroom`, `Plugins`) stay hidden until
    /// backed by real networking and runtime implementations.
    pub(crate) fn open_dialog(self, dialog: EcoDialog, panes: Panes) {
        if matches!(
            dialog,
            EcoDialog::LiveRelay | EcoDialog::Classroom | EcoDialog::Plugins
        ) {
            self.active_dialog.set(EcoDialog::None);
            return;
        }
        let inner = self.ensure_initialized();
        inner.status.set(String::new());
        match dialog {
            EcoDialog::KnowledgeGraph => rebuild_knowledge_graph(inner, panes),
            EcoDialog::SyncAndShare => {
                if inner.sync_folder.get_untracked().is_empty() {
                    inner
                        .sync_folder
                        .set(default_sync_folder().to_string_lossy().into_owned());
                }
            }
            _ => {}
        }
        self.active_dialog.set(dialog);
    }
}

#[cfg(test)]
fn format_sandbox_summary(attachment: &SandboxAttachment, limits: &SecurityLimits) -> String {
    let containment = match attachment.kind {
        PlatformSandboxKind::WindowsJobAndRestrictedToken => "Windows Job Object",
        PlatformSandboxKind::PosixRlimitFallback => "POSIX resource limits",
        PlatformSandboxKind::PortableMetadataOnly => "Portable policy guard",
        _ => "Platform policy guard",
    };
    let token = match attachment.token_state {
        TokenState::Restricted => "restricted token",
        TokenState::Standard => "standard token",
        _ => "platform token",
    };
    let memory_mib = limits.worker_memory_cap_bytes / (1024 * 1024);
    let timeout_secs = limits.worker_timeout.as_secs();
    format!(
        "Plugins: {containment} ({token}, {memory_mib} MiB cap, {timeout_secs}s timeout); \
         PDF preflight: max {} pages (documents render in-process)",
        limits.max_pages,
    )
}

/// Renders whichever Phase 8/9 ecosystem dialog is active.
pub(crate) fn ecosystem_dialogs(
    state: EcosystemUiState,
    panes: Panes,
    workspaces: Workspaces,
    live: Live,
) -> impl IntoElement {
    when(
        move || state.any_dialog_open(),
        move || {
            dynamic(move || match state.active_dialog.get() {
                EcoDialog::None
                | EcoDialog::LiveRelay
                | EcoDialog::Classroom
                | EcoDialog::Plugins => view().into_element(),
                EcoDialog::CameraScan => camera_scan_dialog(state, workspaces).into_element(),
                EcoDialog::ExcerptBoard => {
                    excerpt_board_dialog(state, panes, workspaces).into_element()
                }
                EcoDialog::KnowledgeGraph => {
                    knowledge_graph_dialog(state, panes, workspaces).into_element()
                }
                EcoDialog::SyncAndShare => {
                    sync_share_dialog(state, panes, workspaces, live).into_element()
                }
            })
        },
    )
}

/// Monotonic sequence counter ensuring every extracted `.exbundle` PDF receives a unique path.
static BUNDLE_EXTRACT_SEQ: AtomicU64 = AtomicU64::new(1);

/// Default persistent directory for folder-based workspace sync (stored under the app data folder
/// rather than the OS temporary directory so Windows Temp cleanup cannot remove synced state).
fn default_sync_folder() -> PathBuf {
    settings::folder()
        .unwrap_or_else(|| std::env::temp_dir().join("ecclesiapdf"))
        .join("workspace-sync")
}

/// Allocates a unique app-generated filename inside `temp_dir()/ecclesiapdf-bundles` for an
/// extracted `.exbundle` PDF, never trusting `bundle_id` in filesystem paths.
fn next_extracted_bundle_pdf_path() -> PathBuf {
    let seq = BUNDLE_EXTRACT_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = now_ms();
    std::env::temp_dir()
        .join("ecclesiapdf-bundles")
        .join(format!("bundle-{ts}-{seq}.pdf"))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn current_target_os() -> TargetOs {
    if cfg!(target_os = "macos") {
        TargetOs::MacOs
    } else if cfg!(target_os = "linux") {
        TargetOs::Linux
    } else {
        TargetOs::Windows
    }
}

fn decode_path_to_raw_image(path: &PathBuf) -> Result<RawImage, String> {
    let doc = ecclesia_mupdf::Document::open(path).map_err(|e| e.to_string())?;
    let page = doc.load_page(0).map_err(|e| e.to_string())?;
    let pixmap = page
        .render(&Matrix::IDENTITY, Background::White)
        .map_err(|e| e.to_string())?;
    let w = pixmap.width();
    let h = pixmap.height();
    let stride = pixmap.stride();
    let comps = pixmap.components();
    let samples = pixmap.samples();
    let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
    for y in 0..(h as usize) {
        let row = &samples[y * stride..];
        for x in 0..(w as usize) {
            let off = x * comps;
            if off + 2 < row.len() {
                rgb.push(row[off]);
                rgb.push(row[off + 1]);
                rgb.push(row[off + 2]);
            }
        }
    }
    RawImage::try_new(w, h, ScanPixelFormat::Rgb8, rgb).map_err(|e| e.to_string())
}

fn camera_scan_dialog(state: EcosystemUiState, workspaces: Workspaces) -> impl IntoElement {
    let close = move || state.close();
    let state = state.ensure_initialized();

    let pick_scans = move || {
        let answer = file_dialog()
            .title(t!("eco.scan.pick"))
            .filter(FileFilter::new(
                t!("eco.scan.filter"),
                ["png", "jpg", "jpeg", "bmp", "webp", "pdf"],
            ))
            .open_files();
        spawn(async move {
            if let Ok(paths) = answer.await
                && !paths.is_empty()
            {
                let count = paths.len();
                state.scan_paths.with(|slot| *slot = paths);
                state.scan_rev.update(|r| *r = r.wrapping_add(1));
                state.status.set(t!("eco.scan.queued", count = count));
            }
        });
    };

    let build_scan_pdf = move || {
        let paths = state.scan_paths.with(|p| p.clone());
        if paths.is_empty() {
            state.status.set(t!("eco.scan.empty"));
            return;
        }
        let cleanup = state.scan_cleanup.get_untracked();
        let paper = state.scan_paper.get_untracked();
        let answer = file_dialog()
            .title(t!("eco.scan.save"))
            .file_name("scanned-document.pdf")
            .filter(FileFilter::new(t!("filter.pdf"), ["pdf"]))
            .save_file();
        spawn(async move {
            let Ok(Some(dest)) = answer.await else {
                return;
            };
            let res = blocking(move || -> Result<(Vec<u8>, usize, usize), String> {
                let mut sources = Vec::with_capacity(paths.len());
                let mut quad_hits = 0usize;
                for p in &paths {
                    let img = decode_path_to_raw_image(p)?;
                    let quads = detect_document_quads(&img).unwrap_or_default();
                    let chosen = quads.first().map(|q| q.corners);
                    if chosen.is_some() {
                        quad_hits += 1;
                    }
                    sources.push(ScanSource::RawCameraFrame {
                        image: img,
                        quad: chosen,
                    });
                }
                let opts = ScanPdfOptions {
                    paper,
                    cleanup,
                    keystone: KeystoneTarget::AutoAspect,
                    ..ScanPdfOptions::default()
                };
                let out = build_scanned_pdf(&sources, &opts, None).map_err(|e| e.to_string())?;
                Ok((out.pdf_bytes, out.page_count, quad_hits))
            })
            .await;
            match res {
                Ok(Ok((pdf_bytes, page_count, quads))) => {
                    if write_atomically(&dest, &pdf_bytes).is_ok() {
                        state
                            .status
                            .set(t!("eco.scan.built", pages = page_count, quads = quads));
                        workspaces.open_paths(vec![dest]);
                    }
                }
                Ok(Err(err)) => state.status.set(err),
                Err(err) => state.status.set(err.to_string()),
            }
        });
    };

    let body = card(
        view()
            .w(px(560.0))
            .p_4()
            .gap_3()
            .child(status_caption(move || {
                let _r = state.scan_rev.get();
                let count = state.scan_paths.with(|p| p.len());
                t!("eco.scan.queued", count = count)
            }))
            .child(
                segmented()
                    .child(segment_owned(
                        t!("eco.scan.preset_color"),
                        move || state.scan_cleanup.get() == CleanupPreset::DocumentColor,
                        move || state.scan_cleanup.set(CleanupPreset::DocumentColor),
                    ))
                    .child(segment_owned(
                        t!("eco.scan.preset_whiteboard"),
                        move || state.scan_cleanup.get() == CleanupPreset::Whiteboard,
                        move || state.scan_cleanup.set(CleanupPreset::Whiteboard),
                    ))
                    .child(segment_owned(
                        t!("eco.scan.preset_bw"),
                        move || state.scan_cleanup.get() == CleanupPreset::BlackAndWhite,
                        move || state.scan_cleanup.set(CleanupPreset::BlackAndWhite),
                    ))
                    .child(segment_owned(
                        t!("eco.scan.preset_original"),
                        move || state.scan_cleanup.get() == CleanupPreset::Original,
                        move || state.scan_cleanup.set(CleanupPreset::Original),
                    )),
            )
            .child(
                segmented()
                    .child(segment_owned(
                        "A4".to_owned(),
                        move || state.scan_paper.get() == PdfPaperSize::A4,
                        move || state.scan_paper.set(PdfPaperSize::A4),
                    ))
                    .child(segment_owned(
                        "Letter".to_owned(),
                        move || state.scan_paper.get() == PdfPaperSize::Letter,
                        move || state.scan_paper.set(PdfPaperSize::Letter),
                    ))
                    .child(segment_owned(
                        t!("eco.scan.paper_fit"),
                        move || state.scan_paper.get() == PdfPaperSize::FitToImage,
                        move || state.scan_paper.set(PdfPaperSize::FitToImage),
                    )),
            )
            .child(when(
                move || !state.status.get().is_empty(),
                move || status_caption(move || state.status.get()),
            ))
            .child(
                view()
                    .flex_row()
                    .justify_between()
                    .gap_2()
                    .child(pill_button(t!("eco.scan.pick_btn"), false, pick_scans))
                    .child(
                        view()
                            .flex_row()
                            .gap_2()
                            .child(pill_button(t!("action.close"), false, close))
                            .child(pill_button(t!("eco.scan.build_btn"), true, build_scan_pdf)),
                    ),
            ),
    );
    list_dialog(t!("eco.scan.title"), close, body)
}

fn excerpt_board_dialog(
    state: EcosystemUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let close = move || state.close();
    let state = state.ensure_initialized();

    let add_excerpt = move || {
        let title_draft = state.board_excerpt_title.get_untracked();
        let body_draft = state.board_excerpt_text.get_untracked();
        let role = state.board_role.get_untracked();
        let active_path = panes.active().tabs.shown_path();
        let page = panes.active().pages.current();
        let text_val = if !body_draft.trim().is_empty() {
            body_draft.trim().to_owned()
        } else if let Some(ref path) = active_path
            && let Ok(doc) = ecclesia_mupdf::Document::open(path)
            && let Ok(pg) = doc.load_page(page)
            && let Ok(tp) = pg.text(None)
            && let Ok(raw) = tp.text()
            && !raw.trim().is_empty()
        {
            raw.trim().chars().take(160).collect()
        } else {
            format!("Excerpt from page {}", page + 1)
        };
        let card_id = format!("card-{}", new_id());
        let heading = if title_draft.trim().is_empty() {
            format!("Note p.{}", page + 1)
        } else {
            title_draft.trim().to_owned()
        };
        let count = state.with_board(|b| b.card_count());
        let col = (count % 4) as f64;
        let row = (count / 4) as f64;
        let kind = match active_path {
            Some(path) => CardKind::TextExcerpt {
                anchor: DocumentAnchor {
                    document_path: path.clone(),
                    document_id: path.to_string_lossy().into_owned(),
                    page,
                    quads: Vec::new(),
                    quote: None,
                },
                excerpt: text_val,
            },
            None => CardKind::StickyNote { markdown: text_val },
        };
        state.with_board(|b| {
            b.upsert_card(BoardCard {
                id: card_id,
                title: heading,
                bounds: BoardRect::new(40.0 + col * 240.0, 40.0 + row * 160.0, 210.0, 125.0),
                role,
                kind,
                group_id: None,
                color: None,
                tags: Vec::new(),
            });
        });
        state.board_excerpt_title.set(String::new());
        state.board_excerpt_text.set(String::new());
        state.board_rev.update(|r| *r = r.wrapping_add(1));
    };

    let group_all_cards = move || {
        let gtitle = state.board_group_title.get_untracked();
        let label = if gtitle.trim().is_empty() {
            "Argument Group".to_owned()
        } else {
            gtitle.trim().to_owned()
        };
        state.with_board(|b| {
            let ids: Vec<String> = b.card_ids().map(str::to_owned).collect();
            let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
            if let Err(err) = b.upsert_group("grp-main", &label, "#3b82f6", &refs) {
                state.status.set(err.to_string());
            } else {
                state
                    .status
                    .set(t!("eco.board.grouped", count = refs.len()));
            }
        });
        state.board_rev.update(|r| *r = r.wrapping_add(1));
    };

    let connect_last_two = move || {
        let kind = state.board_conn_kind.get_untracked();
        state.with_board(|b| {
            let ids: Vec<String> = b.card_ids().map(str::to_owned).collect();
            if ids.len() < 2 {
                state.status.set(t!("eco.board.need_two"));
                return;
            }
            let from = ids[ids.len() - 1].clone();
            let to = ids[ids.len() - 2].clone();
            let cid = format!("conn-{}", new_id());
            match b.connect(BoardConnector {
                id: cid,
                from_card: from,
                to_card: to,
                label: format!("{kind:?}"),
                kind,
                control_offset: (0.0, 0.0),
            }) {
                Ok(()) => state.status.set(t!("eco.board.connected")),
                Err(err) => state.status.set(err.to_string()),
            }
        });
        state.board_rev.update(|r| *r = r.wrapping_add(1));
    };

    let validate_chains = move || {
        let summary = state.with_board(|b| match validate_evidence_dag(b) {
            Ok(order) => {
                let first_chains = order
                    .iter()
                    .find_map(|id| {
                        let chains = query_evidence_chains(b, id).ok()?;
                        (!chains.is_empty()).then_some(chains.len())
                    })
                    .unwrap_or(0);
                format!(
                    "DAG OK ({} nodes, {} evidence chains)",
                    order.len(),
                    first_chains
                )
            }
            Err(err) => err.to_string(),
        });
        state.status.set(summary);
    };

    let export_board = move |kind: &'static str| {
        let (ext, payload): (&str, Result<Vec<u8>, String>) = state.with_board(|b| match kind {
            "exboard" => ("exboard", export_exboard_zip(b).map_err(|e| e.to_string())),
            "svg" => ("svg", Ok(export_board_svg(b).into_bytes())),
            "png" => (
                "png",
                export_board_png_summary(b, 1200, 800).map_err(|e| e.to_string()),
            ),
            "chains" => (
                "md",
                export_evidence_chains_markdown(b)
                    .map(String::into_bytes)
                    .map_err(|e| e.to_string()),
            ),
            _ => ("md", Ok(export_board_markdown(b).into_bytes())),
        });
        let data = match payload {
            Ok(bytes) => bytes,
            Err(err) => {
                state.status.set(err);
                return;
            }
        };
        let answer = file_dialog()
            .title(t!("eco.board.export"))
            .file_name(format!("research-board.{ext}"))
            .filter(FileFilter::new(ext.to_uppercase(), [ext]))
            .save_file();
        spawn(async move {
            if let Ok(Some(path)) = answer.await
                && write_atomically(&path, &data).is_ok()
            {
                state.status.set(t!("pro.saved"));
            }
        });
    };

    let import_board = move || {
        let answer = file_dialog()
            .title(t!("eco.board.import"))
            .filter(FileFilter::new("EcclesiaPDF Board", ["exboard"]))
            .open_file();
        spawn(async move {
            let Ok(Some(path)) = answer.await else {
                return;
            };
            if let Ok(bytes) = std::fs::read(&path) {
                match import_exboard_zip(&bytes) {
                    Ok(loaded) => {
                        let count = loaded.card_count();
                        state.board.with(|slot| *slot = Some(loaded));
                        state.board_rev.update(|r| *r = r.wrapping_add(1));
                        state.status.set(t!("eco.board.imported", count = count));
                    }
                    Err(err) => state.status.set(err.to_string()),
                }
            }
        });
    };

    let body = card(
        view()
            .w(px(660.0))
            .max_h(px(600.0))
            .p_4()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .gap_2()
                    .child(labeled_field(
                        move || state.board_excerpt_title.get(),
                        move |v| state.board_excerpt_title.set(v),
                        t!("eco.board.title_placeholder"),
                        t!("eco.board.title_label"),
                    ))
                    .child(labeled_field(
                        move || state.board_excerpt_text.get(),
                        move |v| state.board_excerpt_text.set(v),
                        t!("eco.board.text_placeholder"),
                        t!("eco.board.text_label"),
                    )),
            )
            .child(
                segmented()
                    .child(segment_owned(
                        t!("eco.board.role_claim"),
                        move || state.board_role.get() == ArgumentRole::Claim,
                        move || state.board_role.set(ArgumentRole::Claim),
                    ))
                    .child(segment_owned(
                        t!("eco.board.role_support"),
                        move || state.board_role.get() == ArgumentRole::Support,
                        move || state.board_role.set(ArgumentRole::Support),
                    ))
                    .child(segment_owned(
                        t!("eco.board.role_objection"),
                        move || state.board_role.get() == ArgumentRole::Objection,
                        move || state.board_role.set(ArgumentRole::Objection),
                    ))
                    .child(segment_owned(
                        t!("eco.board.role_evidence"),
                        move || state.board_role.get() == ArgumentRole::Evidence,
                        move || state.board_role.set(ArgumentRole::Evidence),
                    )),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button(t!("eco.board.add_card"), true, add_excerpt))
                    .child(pill_button(
                        t!("eco.board.group_btn"),
                        false,
                        group_all_cards,
                    ))
                    .child(pill_button(
                        t!("eco.board.connect_btn"),
                        false,
                        connect_last_two,
                    ))
                    .child(pill_button(
                        t!("eco.board.validate_dag"),
                        false,
                        validate_chains,
                    ))
                    .child(pill_button(t!("eco.board.zoom_in"), false, move || {
                        state.with_board(|b| b.viewport_mut().zoom_at(1.25, 300.0, 200.0));
                        state.board_rev.update(|r| *r = r.wrapping_add(1));
                    })),
            )
            .child(
                crate::scroll_bar::popup_scroll(dynamic(move || {
                    let _rev = state.board_rev.get();
                    state.with_board(|b| {
                        let outline = export_board_outline(b);
                        let anchors: Vec<(String, PathBuf, usize)> = b
                            .cards()
                            .filter_map(|c| {
                                c.anchor().map(|a| {
                                    (
                                        format!("{} (p.{})", c.title, a.page + 1),
                                        a.document_path.clone(),
                                        a.page,
                                    )
                                })
                            })
                            .collect();
                        let mut col = view().gap_2().child(
                            text(outline)
                                .text_size(px(12.0))
                                .text_color(move || theme().foreground),
                        );
                        for (label, path, page) in anchors {
                            col = col.child(pill_button(
                                t!("eco.board.jump_source", item = label),
                                false,
                                move || {
                                    workspaces.open_paths(vec![path.clone()]);
                                    panes.active().go_to(page);
                                },
                            ));
                        }
                        col
                    })
                }))
                .max_h(px(190.0)),
            )
            .child(when(
                move || !state.status.get().is_empty(),
                move || status_caption(move || state.status.get()),
            ))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .justify_between()
                    .gap_2()
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .gap_2()
                            .child(pill_button("SVG", false, move || export_board("svg")))
                            .child(pill_button("PNG", false, move || export_board("png")))
                            .child(pill_button("MD", false, move || export_board("md")))
                            .child(pill_button(
                                t!("eco.board.export_chains"),
                                false,
                                move || export_board("chains"),
                            ))
                            .child(pill_button(".exboard", false, move || {
                                export_board("exboard")
                            }))
                            .child(pill_button(t!("eco.board.import"), false, import_board)),
                    )
                    .child(pill_button(t!("action.close"), false, close)),
            ),
    );
    list_dialog(t!("eco.board.title"), close, body)
}

fn rebuild_knowledge_graph(state: EcosystemInner, panes: Panes) {
    let mut docs = Vec::new();
    let mut notes = Vec::new();
    if let Some(store) = app_library::store() {
        if let Ok(items) = store.read(|conn| list_items(conn, &LibraryFilter::default())) {
            for item in items {
                docs.push(DocumentGraphInput {
                    title: if item.title.is_empty() {
                        item.path
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    } else {
                        item.title
                    },
                    path: item.path,
                    tags: item.tags,
                    cited_keys: Vec::new(),
                    cluster: Some("library".to_owned()),
                });
            }
        }
        if let Ok(all_notes) = Notes::new(store).list() {
            notes = all_notes;
        }
    }
    if let Some(active) = panes.active().tabs.shown_path()
        && !docs.iter().any(|d| d.path == active)
    {
        docs.push(DocumentGraphInput {
            title: active
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Active PDF".to_owned()),
            path: active,
            tags: vec!["open".to_owned()],
            cited_keys: Vec::new(),
            cluster: Some("open".to_owned()),
        });
    }
    let mut built = KnowledgeGraph::from_library(&docs, &notes, &[]);
    let _metrics = built.run_layout(30, &LayoutConfig::default());
    state.graph.with(|g| *g = Some(built));
    state.graph_rev.update(|r| *r = r.wrapping_add(1));
}

fn knowledge_graph_dialog(
    state: EcosystemUiState,
    panes: Panes,
    workspaces: Workspaces,
) -> impl IntoElement {
    let close = move || state.close();
    let state = state.ensure_initialized();
    let body = card(
        view()
            .w(px(620.0))
            .max_h(px(580.0))
            .p_4()
            .gap_3()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(labeled_field(
                        move || state.graph_search.get(),
                        move |v| state.graph_search.set(v),
                        t!("eco.graph.search_placeholder"),
                        t!("eco.graph.search"),
                    ))
                    .child(pill_button(t!("eco.graph.refresh"), false, move || {
                        rebuild_knowledge_graph(state, panes)
                    }))
                    .child(pill_button(
                        t!("eco.graph.toggle_orphans"),
                        false,
                        move || state.graph_hide_orphans.update(|v| *v = !*v),
                    )),
            )
            .child(
                segmented()
                    .child(segment_owned(
                        t!("eco.graph.all"),
                        move || state.graph_kind.get().is_none(),
                        move || state.graph_kind.set(None),
                    ))
                    .child(segment_owned(
                        t!("eco.graph.docs"),
                        move || state.graph_kind.get() == Some(GraphNodeKind::Document),
                        move || state.graph_kind.set(Some(GraphNodeKind::Document)),
                    ))
                    .child(segment_owned(
                        t!("eco.graph.notes"),
                        move || state.graph_kind.get() == Some(GraphNodeKind::Note),
                        move || state.graph_kind.set(Some(GraphNodeKind::Note)),
                    ))
                    .child(segment_owned(
                        t!("eco.graph.tags"),
                        move || state.graph_kind.get() == Some(GraphNodeKind::Tag),
                        move || state.graph_kind.set(Some(GraphNodeKind::Tag)),
                    ))
                    .child(segment_owned(
                        t!("eco.graph.citations"),
                        move || state.graph_kind.get() == Some(GraphNodeKind::Citation),
                        move || state.graph_kind.set(Some(GraphNodeKind::Citation)),
                    )),
            )
            .child(
                crate::scroll_bar::popup_scroll(dynamic(move || {
                    let _rev = state.graph_rev.get();
                    let mut filter = GraphFilter::default();
                    if let Some(kind) = state.graph_kind.get() {
                        filter.kinds.insert(kind);
                    }
                    let q = state.graph_search.get();
                    if !q.trim().is_empty() {
                        filter.search_query = Some(q);
                    }
                    if state.graph_hide_orphans.get() {
                        filter.orphan_visibility = OrphanVisibility::Exclude;
                    }
                    let projection = state.with_graph(|g| filter_graph(g, &filter));
                    let summary = format!(
                        "{} nodes / {} edges | clusters: {}",
                        projection.nodes.len(),
                        projection.edges.len(),
                        projection.cluster_counts.len()
                    );
                    let mut list = view()
                        .gap_2()
                        .child(status_caption(move || summary.clone()));
                    for node in projection.nodes.into_iter().take(30) {
                        let doc_path = node
                            .id
                            .strip_prefix("doc:")
                            .map(PathBuf::from)
                            .filter(|p| p.exists());
                        let line = format!(
                            "[{:?}] {} ({}) @ ({:.0}, {:.0})",
                            node.kind, node.label, node.cluster, node.x, node.y
                        );
                        let row = view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(text(line).text_size(px(12.0)));
                        list = list.child(if let Some(path) = doc_path {
                            row.child(pill_button(t!("action.open"), false, move || {
                                workspaces.open_paths(vec![path.clone()]);
                            }))
                        } else {
                            row
                        });
                    }
                    list
                }))
                .max_h(px(260.0)),
            )
            .child(view().flex_row().justify_end().child(pill_button(
                t!("action.close"),
                false,
                close,
            ))),
    );
    list_dialog(t!("eco.graph.title"), close, body)
}

fn sync_share_dialog(
    state: EcosystemUiState,
    panes: Panes,
    workspaces: Workspaces,
    live: Live,
) -> impl IntoElement {
    let close = move || state.close();
    let state = state.ensure_initialized();
    if state.sync_folder.get_untracked().is_empty() {
        state
            .sync_folder
            .set(default_sync_folder().to_string_lossy().into_owned());
    }

    let pick_sync_dir = move || {
        let answer = file_dialog()
            .title(t!("eco.sync.pick_folder"))
            .open_folder();
        spawn(async move {
            if let Ok(Some(dir)) = answer.await {
                state.sync_folder.set(dir.to_string_lossy().into_owned());
            }
        });
    };

    let push_workspaces = move || {
        let Some(store) = app_library::store() else {
            state.status.set(t!("eco.sync.no_store"));
            return;
        };
        let root = state.sync_folder.get_untracked();
        let dev = state.sync_device_id.get_untracked();
        let fsync = FolderSync::new(&root, "workspaces", &dev, PayloadSecurity::Plaintext);
        let mut clock = HlcTimestamp::new(&dev, now_ms());
        let path_map = DevicePathMap::new();
        match export_workspaces_to_sync(store, &fsync, &path_map, &mut clock, now_ms()) {
            Ok(n) => state.status.set(t!("eco.sync.pushed", count = n)),
            Err(err) => state.status.set(err.to_string()),
        }
    };

    let pull_workspaces = move || {
        let Some(store) = app_library::store() else {
            state.status.set(t!("eco.sync.no_store"));
            return;
        };
        let root = state.sync_folder.get_untracked();
        let dev = state.sync_device_id.get_untracked();
        let fsync = FolderSync::new(&root, "workspaces", &dev, PayloadSecurity::Plaintext);
        let cleaned = fsync.clean_conflicted_copies().unwrap_or(0);
        let path_map = DevicePathMap::new();
        match import_workspaces_from_sync(store, &fsync, &path_map) {
            Ok(n) => state
                .status
                .set(t!("eco.sync.pulled", count = n, cleaned = cleaned)),
            Err(err) => state.status.set(err.to_string()),
        }
    };

    let export_portable = move || {
        let target_os = state.sync_target_os.get_untracked();
        let raw_json = live.read(|s| {
            serde_json::json!({
                "theme": s.text("theme").unwrap_or_default(),
                "language": s.text("language").unwrap_or_default(),
                "cad_enhance_mode": s.text(super::pro_pdf_ui::CAD_ENHANCE_MODE).unwrap_or("auto"),
                "ai_consent_mode": s.text(super::ai_ui::AI_CONSENT_MODE).unwrap_or("local"),
            })
        });
        let portable = sanitize_local_settings(&raw_json, current_target_os());
        let materialized = materialize_for_os(&portable, target_os);
        let bytes = serde_json::to_vec_pretty(&materialized).unwrap_or_default();
        let answer = file_dialog()
            .title(t!("eco.sync.export_settings"))
            .file_name("ecclesiapdf-portable-settings.json")
            .filter(FileFilter::new("JSON", ["json"]))
            .save_file();
        spawn(async move {
            if let Ok(Some(dest)) = answer.await
                && write_atomically(&dest, &bytes).is_ok()
            {
                state.status.set(t!("pro.saved"));
            }
        });
    };

    let import_portable = move || {
        let answer = file_dialog()
            .title(t!("eco.sync.import_settings"))
            .filter(FileFilter::new("JSON", ["json"]))
            .open_file();
        spawn(async move {
            let Ok(Some(path)) = answer.await else {
                return;
            };
            if let Ok(text) = std::fs::read_to_string(&path)
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
            {
                let portable = sanitize_local_settings(&val, current_target_os());
                let applied = materialize_for_os(&portable, current_target_os());
                let keys_count = applied.as_object().map_or(0, serde_json::Map::len);
                state
                    .status
                    .set(t!("eco.sync.imported_settings", count = keys_count));
            }
        });
    };

    let export_bundle = move || {
        let Some(path) = panes.active().tabs.shown_path() else {
            return;
        };
        let Ok(pdf_bytes) = std::fs::read(&path) else {
            return;
        };
        let title = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "bundle".to_owned());
        let file_name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "document.pdf".to_owned());
        let dev = state.sync_device_id.get_untracked();
        let bundle = ShareBundle {
            bundle_id: new_id(),
            title: title.clone(),
            doc_id: file_name.clone(),
            author_device: dev.clone(),
            created_at: (now_ms() / 1000) as i64,
            pdf_bytes,
            annotations: Vec::new(),
            notes: vec![BundleNote {
                note_id: new_id(),
                title: title.clone(),
                body: format!("Shared from {file_name}"),
                file_token: None,
                page: Some(panes.active().pages.current()),
                tags: Vec::new(),
                stamp: HlcTimestamp::new(&dev, now_ms()),
            }],
            boards: std::collections::BTreeMap::new(),
            audio_clips: std::collections::BTreeMap::new(),
        };
        let Ok(zip_bytes) = pack_exbundle(&bundle, None) else {
            return;
        };
        let answer = file_dialog()
            .title(t!("eco.sync.save_bundle"))
            .file_name(format!("{title}.exbundle"))
            .filter(FileFilter::new("EcclesiaPDF Bundle", ["exbundle"]))
            .save_file();
        spawn(async move {
            if let Ok(Some(dest)) = answer.await
                && write_atomically(&dest, &zip_bytes).is_ok()
            {
                state.status.set(t!("eco.sync.bundle_saved"));
            }
        });
    };

    let import_bundle = move || {
        let answer = file_dialog()
            .title(t!("eco.sync.open_bundle"))
            .filter(FileFilter::new("EcclesiaPDF Bundle", ["exbundle"]))
            .open_file();
        spawn(async move {
            let Ok(Some(path)) = answer.await else {
                return;
            };
            let Ok(bytes) = std::fs::read(&path) else {
                return;
            };
            match unpack_exbundle(&bytes, BundleVerification::DigestOnly) {
                Ok(bundle) => {
                    let out_pdf = next_extracted_bundle_pdf_path();
                    if write_atomically(&out_pdf, &bundle.pdf_bytes).is_ok() {
                        workspaces.open_paths(vec![out_pdf]);
                        state.status.set(t!(
                            "eco.sync.bundle_opened",
                            title = bundle.title,
                            notes = bundle.notes.len()
                        ));
                    }
                }
                Err(err) => state.status.set(err.to_string()),
            }
        });
    };

    let tab_content = dynamic(move || match state.sync_tab.get() {
        SyncTab::FolderSync => view()
            .gap_3()
            .child(labeled_field(
                move || state.sync_folder.get(),
                move |v| state.sync_folder.set(v),
                t!("eco.sync.folder_placeholder"),
                t!("eco.sync.folder_label"),
            ))
            .child(labeled_field(
                move || state.sync_device_id.get(),
                move |v| state.sync_device_id.set(v),
                "desktop-1".to_owned(),
                t!("eco.sync.device_label"),
            ))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .child(pill_button(
                        t!("eco.sync.pick_folder"),
                        false,
                        pick_sync_dir,
                    ))
                    .child(pill_button(t!("eco.sync.push_btn"), true, push_workspaces))
                    .child(pill_button(t!("eco.sync.pull_btn"), false, pull_workspaces)),
            )
            .into_element(),
        SyncTab::PortableSettings => view()
            .gap_3()
            .child(
                segmented()
                    .child(segment_owned(
                        "Windows".to_owned(),
                        move || state.sync_target_os.get() == TargetOs::Windows,
                        move || state.sync_target_os.set(TargetOs::Windows),
                    ))
                    .child(segment_owned(
                        "macOS".to_owned(),
                        move || state.sync_target_os.get() == TargetOs::MacOs,
                        move || state.sync_target_os.set(TargetOs::MacOs),
                    ))
                    .child(segment_owned(
                        "Linux".to_owned(),
                        move || state.sync_target_os.get() == TargetOs::Linux,
                        move || state.sync_target_os.set(TargetOs::Linux),
                    )),
            )
            .child(
                view()
                    .flex_row()
                    .gap_2()
                    .child(pill_button(
                        t!("eco.sync.export_settings"),
                        true,
                        export_portable,
                    ))
                    .child(pill_button(
                        t!("eco.sync.import_settings"),
                        false,
                        import_portable,
                    )),
            )
            .into_element(),
        SyncTab::ShareBundle => view()
            .gap_3()
            .child(status_caption(move || t!("eco.sync.bundle_hint")))
            .child(
                view()
                    .flex_row()
                    .gap_2()
                    .child(pill_button(t!("eco.sync.save_bundle"), true, export_bundle))
                    .child(pill_button(
                        t!("eco.sync.open_bundle"),
                        false,
                        import_bundle,
                    )),
            )
            .into_element(),
    });

    let body = card(
        view()
            .w(px(580.0))
            .p_4()
            .gap_3()
            .child(
                segmented()
                    .child(segment_owned(
                        t!("eco.sync.tab_folder"),
                        move || state.sync_tab.get() == SyncTab::FolderSync,
                        move || state.sync_tab.set(SyncTab::FolderSync),
                    ))
                    .child(segment_owned(
                        t!("eco.sync.tab_settings"),
                        move || state.sync_tab.get() == SyncTab::PortableSettings,
                        move || state.sync_tab.set(SyncTab::PortableSettings),
                    ))
                    .child(segment_owned(
                        t!("eco.sync.tab_bundle"),
                        move || state.sync_tab.get() == SyncTab::ShareBundle,
                        move || state.sync_tab.set(SyncTab::ShareBundle),
                    )),
            )
            .child(tab_content)
            .child(when(
                move || !state.status.get().is_empty(),
                move || status_caption(move || state.status.get()),
            ))
            .child(view().flex_row().justify_end().child(pill_button(
                t!("action.close"),
                false,
                close,
            ))),
    );
    list_dialog(t!("eco.sync.title"), close, body)
}

#[cfg(test)]
mod tests {
    use ecclesia_core::sandbox::JobAssignment;

    use super::*;

    #[test]
    fn extracted_bundle_pdf_paths_are_unique_and_confined_to_bundles_dir() {
        let first = next_extracted_bundle_pdf_path();
        let second = next_extracted_bundle_pdf_path();
        assert_ne!(
            first, second,
            "each extracted bundle must get a unique path"
        );
        let expected_parent = std::env::temp_dir().join("ecclesiapdf-bundles");
        assert_eq!(first.parent(), Some(expected_parent.as_path()));
        assert_eq!(second.parent(), Some(expected_parent.as_path()));
        let first_name = first
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        assert!(first_name.starts_with("bundle-") && first_name.ends_with(".pdf"));
    }

    #[test]
    fn default_sync_folder_uses_workspace_sync_subdir() {
        let dir = default_sync_folder();
        assert_eq!(
            dir.file_name().and_then(|n| n.to_str()),
            Some("workspace-sync")
        );
    }

    #[test]
    fn sandbox_summary_is_human_readable_and_truthful() {
        let limits = SecurityLimits::default();
        let win_att = SandboxAttachment {
            kind: PlatformSandboxKind::WindowsJobAndRestrictedToken,
            memory_cap_bytes: limits.worker_memory_cap_bytes,
            active_process_limit: 1,
            token_state: TokenState::Restricted,
            job_assigned: JobAssignment::Unassigned,
        };
        let win_summary = format_sandbox_summary(&win_att, &limits);
        assert!(win_summary.contains("Plugins: Windows Job Object (restricted token"));
        assert!(win_summary.contains("PDF preflight: max "));
        assert!(win_summary.contains("documents render in-process"));
        assert!(!win_summary.contains("WindowsJobAndRestrictedToken"));
        assert!(!win_summary.contains("Restricted"));
        assert!(!win_summary.to_ascii_lowercase().contains("per-tab"));
        assert!(!win_summary.contains('\u{2014}'));

        let posix_att = SandboxAttachment {
            kind: PlatformSandboxKind::PosixRlimitFallback,
            memory_cap_bytes: limits.worker_memory_cap_bytes,
            active_process_limit: 1,
            token_state: TokenState::Standard,
            job_assigned: JobAssignment::Unassigned,
        };
        let posix_summary = format_sandbox_summary(&posix_att, &limits);
        assert!(posix_summary.contains("Plugins: POSIX resource limits (standard token"));
        assert!(posix_summary.contains("documents render in-process"));
        assert!(!posix_summary.contains("PosixRlimitFallback"));
    }
}
