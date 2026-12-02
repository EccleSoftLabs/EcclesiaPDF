# Items for later

Ideas and findings to come back to. Not yet in the plan (`EcclesiaPDF_detailed_plan_nov_9th.md`); each item says
what would change there if adopted.

---

## L1. Plugins: themes, skins, interface and features from other developers (noted 2026-11-13)

**Goal:** other people can write plugins that add skins, themes, interface and new functions to EcclesiaPDF.

### What already makes it possible

NSH is built for this. Its own `AGENTS.md` says plugins for native apps use the same machinery as embedded apps. A
Rust app such as EcclesiaPDF can load **signed TSX packages** (`.nshpkg`) written by others at run time. Each package:

- **Runs in a sandbox** (its own QuickJS VM) with memory, time and node limits enforced in Rust.
- **Has capabilities:** it declares what it needs (network hosts, files, web views, host functions); the app grants
  at most what it chooses (`Policy.granted` on the bundle). It is refused before running if its signature,
  certificate, revocations or build number fail.
- **Can use our UI pieces:** it imports the Rust components, modules and classes our crate exports
  (`#[native_module]`), so a plugin's UI looks and works like ours.
- **Can call into the app** through the host channel (`host.call`, which rejects on failure and never throws).
- **Can take our theme** (`AppView::set_theme_overrides`).

On Windows this works in the setup the plan already uses: `nsh-platform-windows`'s `AppView` (a child window) loads
the bundle that `nsh_engine::load_package` / `verify_package` returns.

Sources: `C:\dev\nsh-src\website\docs\signed-packages.md`, `sandbox-and-capabilities.md`, `rust.md` ("Extending a
Rust app with TSX"), `windows.md` ("Embedding in a Win32 app"); `crates/nsh-engine/src/lib.rs` (`load_package`,
`Policy`).

The plan also has pieces a plugin system can sit on:

- **K.16 command table:** every action has one entry, so plugins can add commands, shortcuts and menu items.
- **E.2 tool table:** typed document actions (open, find, annotate, fill forms, organize pages) plugins can call.
- **K.17 themes:** themes are already small shareable TOML files.
- **D8 / K.21 packs:** signing, install, update and removal.
- **§14.2:** packs and plugins are signed and checked before loading.

### What is missing

Today **E.5** (Phase 9) is one paragraph: "signed TSX packages … they call the tool table". That covers automation,
not the goal above.

| Wanted | What it needs | In the plan? |
| --- | --- | --- |
| Themes | A theme package type: colours, fonts, reading themes (paper colours, dark-mode settings) | Partly: theme files exist, not as installable add-ons |
| Skins / icon sets | Icon packs plus swappable styles for named UI parts | No |
| New interface | Named places a plugin can fill: toolbar, sidebar panel, context menu, status bar, settings page, start page, dialogs | No |
| New functions | Plugin commands, events (document opened, page changed, selection, annotation added), new annotation tools, import and export formats | Commands only, through E.2 |
| Drawing on the page | An overlay API: the plugin sends shapes in page coordinates and our native page canvas draws them. Plugins never touch the canvas itself (D5) | No |
| Other people publishing | Developer release keys certified by our root key (NSH's two-level key scheme), a plugin manifest, a permissions screen at install, a catalogue, perhaps an unsigned "developer mode" | No: only our own signing |
| Stable plugin API | Versioned extension points so old plugins keep working | No |

### Recommendation

1. **Design the extension points early, ship plugin loading later.** Define the places plugins can fill in Phase 1
   and build our own features through them, so the API is tested by real use. Opening them to outsiders can wait.
2. **Plugins are TSX packages only.** No native Rust or C plugins (DLLs): they bypass the sandbox, break with
   compiler changes and need a build per OS. Heavy work (OCR, AI, rendering) stays in our Rust code; plugins reach it
   through functions we expose.
3. **Three kinds of package:**
   - themes and skins: data only, no code, safe to install freely;
   - UI plugins: fill the named places;
   - feature plugins: commands, tools and formats, with explicit permissions.

### Risks

- **NSH's API is not frozen yet.** No release is recorded in `nsh-compat` (0.3.0–0.5.0 are not), so plugins built
  against 0.5.0 may break when NSH is updated. Our own plugin API must shield plugin authors from that.
- **Each plugin view runs its own JS engine,** so plugins load only when needed, or they break the startup and memory
  budgets (§13.1).
- **Apple's App Store rules** limit downloading code that changes how an app works; iPad plugins may be limited to
  themes and data, or bundled with the app. (Our understanding; not checked against the current guidelines.)

### If adopted, the plan changes

- §11.13 and §27.16: expand **E.5** and add tags for theme packages, UI extension points, plugin events, page
  overlays, developer signing and the catalogue.
- Phase 1 (§18): define the extension points with K.16 and K.17.
- §14.2: third-party signing and the install-time permissions screen.
- §20: the NSH API-stability risk.

**Not checked:** loading a package in a Windows `AppView` was read from NSH's docs and code, not built or run.

---

## Extended Plan / Features (Adobe Acrobat Parity Roadmap)

Capabilities found in Adobe Acrobat Pro/Standard that are either scoped down in the core plan or not yet included. Captured here so they can be prioritized and scheduled in future phases without expanding the current release scope.

### L2. Full WYSIWYG On-Canvas PDF Editing (extends `O.5`, `O.6`)
- **Goal:** Click any paragraph or embedded image directly on the page canvas to edit text inline with automatic font matching, kerning, multi-line box reflow, and visual image drag/resize/crop/rotate/flip.
- **Also includes:** Interactive on-canvas Link & Button rectangle editor (*Edit -> Link*) to draw clickable links to pages, URLs, or attachments.
- **Builds on:** `ecclesia-core::edit_content` (`edit_text_run`, `reflow_text_in_box`, `SignatureGuard`).

### L3. Visual Form Designer ("Prepare Form") & Full AcroJS Runtime (extends `O.11`)
- **Goal:** Visual drag-and-drop authoring of AcroForm fields (text boxes, checkboxes, radio groups, dropdowns, date pickers, signature fields) with alignment guides and automatic field detection on flat PDFs.
- **Full AcroJS:** Enable MuPDF's sandboxed MuJS (`pdf_enable_js`) beyond the current safe `AF*` calculation subset for complex validation, conditional show/hide rules, and button scripts.
- **XFA Forms (optional/low priority):** Evaluate dynamic LiveCycle XFA rendering beyond AcroForm fallback (currently a documented gap in §14 / Appendix C.1).

### L4. PDF/A, PDF/X & PDF/UA Conversion and Automated Preflight Fixups (extends `O.24`)
- **Goal:** Convert and re-save documents into strict archival (**PDF/A-1b/2b/3b**), press (**PDF/X-1a/4**), and accessible (**PDF/UA**) standards with automated fixups (embedding missing fonts, flattening transparency, normalizing ICC color spaces).
- **Builds on:** `ecclesia-core::print_prod` preflight inspection.

### L5. Accessibility Tag Tree & Reading Order Editor ("Autotag")
- **Goal:** Inspect and edit the PDF structure tag tree (`<H1>`, `<P>`, `<Table>`, `<Figure>`), edit Alt Text on images, reorder logical reading sequence, auto-tag untagged PDFs, and run a full WCAG / PDF/UA conformance checker.

### L6. Expanded Office & Format Conversion (extends `O.9`, `O.10`)
- **Export:** Export PDF tables directly to Excel (`.xlsx`), slides to PowerPoint (`.pptx`), plus RTF and structured HTML.
- **Create PDF:** Convert `.docx`, `.xlsx`, `.pptx`, email (`.msg`/`.eml`), and live web pages (`URL -> PDF`) directly into PDF, plus an optional Windows virtual PDF printer driver.

### L7. Windows Certificate Store, Smart-Card Signing & Enterprise Security (extends `O.14`, `O.15`, `O.19`)
- **Hardware / OS Signing:** Sign PDFs using certificates from the Windows Certificate Store (CNG/CryptoAPI), YubiKeys, and PKCS#11 smart cards, with Adobe Approved Trust List (AATL) chain validation.
- **Advanced Security:** Public-key certificate-based PDF encryption and optional enterprise DRM / Microsoft Purview (AIP) compatibility.

### L8. GUI Batch Automation ("Action Wizard") (extends `E.1`, `E.2`)
- **Goal:** Visual no-code workflow builder in the UI to chain existing CLI/tool actions across folders of PDFs (e.g., OCR -> Bates numbering -> watermark -> compress -> export) and save reusable action presets.

### L9. Direct Hardware Scanner Integration (WIA / TWAIN) (extends `O.21`)
- **Goal:** Scan directly from physical Windows flatbed/ADF scanners via WIA/TWAIN into multi-page searchable PDFs with automatic deskew, despeckle, blank-page removal, and OCR.

### L10. PDF Portfolios (Collections)
- **Goal:** Create, open, browse, and extract multi-file PDF Portfolios (`/Collection`) that package heterogeneous files (PDFs, spreadsheets, Word docs, media) with a cover sheet inside a single `.pdf` container.

### L11. Interactive 3D Models (U3D / PRC) & Rich Media Annotations
- **Goal:** Render and orbit embedded 3D CAD meshes (U3D/PRC) and play embedded audio/video RichMedia annotations inside PDFs.

### L12. Browser-Based Shared Review & External E-Signature Requests (extends `Y.4`)
- **Goal:** Optional link-based review sessions where external reviewers can view and comment without installing the desktop app, plus multi-signer sequential e-signature request workflows with audit logs.
