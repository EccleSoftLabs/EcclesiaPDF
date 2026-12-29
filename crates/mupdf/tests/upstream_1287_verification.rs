//! End-to-end functional verification of upstream Artifex MuPDF 1.28.7,
//! all 7 EcclesiaPDF patches, pure-Rust `jxl-oxide` JPEG-XL decoding,
//! native GB/T 33190 OFD rendering, and multi-threaded stability.

use std::path::PathBuf;
use std::thread;

use ecclesia_mupdf::{Background, Document, Matrix, Reflow, ReflowStyle, html_to_a4_pdf};

/// Real lossless 16x16 solid crimson-red (#DC283C) JPEG XL codestream (34 bytes).
const JXL_RED_16X16: &[u8] = &[
    0xff, 0x0a, 0x43, 0x40, 0x24, 0x08, 0x00, 0x01, 0x00, 0x5c, 0x00, 0x4b, 0x18, 0x8b, 0x15, 0x00,
    0xd4, 0x88, 0x41, 0x33, 0x71, 0x0e, 0x20, 0x06, 0x0e, 0xb4, 0x00, 0xa8, 0xab, 0x39, 0x08, 0xd2,
    0x46, 0x0d,
];

/// Real lossless 16x16 solid blue (#2878DC) WebP image (38 bytes).
const WEBP_BLUE_16X16: &[u8] = &[
    0x52, 0x49, 0x46, 0x46, 0x1e, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x4c,
    0x11, 0x00, 0x00, 0x00, 0x2f, 0x0f, 0xc0, 0x03, 0x00, 0x07, 0xd0, 0xbb, 0xa2, 0x94, 0xbb, 0xff,
    0x81, 0x88, 0xe8, 0x7f, 0x00, 0x00,
];

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus")
}

/// Minimal uncompressed (STORE) ZIP builder for multi-page OFD tests.
fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        let offset = u32::try_from(out.len()).expect("zip offset fits u32");
        let crc = crc32(data);
        let len = u32::try_from(data.len()).expect("entry len fits u32");
        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len()).expect("name len fits u16");

        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = u32::try_from(out.len()).expect("cd offset fits u32");
    let cd_size = u32::try_from(central.len()).expect("cd size fits u32");
    let count = u16::try_from(entries.len()).expect("entry count fits u16");
    out.extend_from_slice(&central);

    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn patch_0002_pure_rust_jxl_and_webp_decode_exact_pixel_colors_through_mupdf() {
    // 1. Real JPEG XL decoded via MuPDF -> jxl_decode.c -> Rust jxl-oxide callback.
    let jxl_doc = Document::from_bytes(JXL_RED_16X16, "crimson.jxl").expect("open real JXL");
    assert_eq!(jxl_doc.page_count().expect("jxl pages"), 1);
    let jxl_page = jxl_doc.load_page(0).expect("jxl page 0");
    let jxl_bounds = jxl_page.bounds().expect("jxl bounds");
    assert!(
        (jxl_bounds.x1 - 16.0).abs() < 0.5,
        "jxl width: {jxl_bounds:?}"
    );
    assert!(
        (jxl_bounds.y1 - 16.0).abs() < 0.5,
        "jxl height: {jxl_bounds:?}"
    );
    let jxl_pix = jxl_page
        .render(&Matrix::scale(1.0, 1.0), Background::White)
        .expect("render JXL");
    assert_eq!(jxl_pix.width(), 16);
    assert_eq!(jxl_pix.height(), 16);
    // Center pixel must match crimson red (~220, 40, 60) within minor color-conversion tolerance.
    let samples = jxl_pix.samples();
    let stride = jxl_pix.stride();
    let comp = jxl_pix.components();
    let idx = 8 * stride + 8 * comp;
    let (r, g, b) = (samples[idx], samples[idx + 1], samples[idx + 2]);
    assert!(
        r > 190 && g < 70 && b < 90,
        "expected crimson red JXL pixel, got RGB({r}, {g}, {b})"
    );

    // 2. Real WebP decoded via Patch 0002 libwebp integration.
    let webp_doc = Document::from_bytes(WEBP_BLUE_16X16, "cobalt.webp").expect("open real WebP");
    assert_eq!(webp_doc.page_count().expect("webp pages"), 1);
    let webp_page = webp_doc.load_page(0).expect("webp page 0");
    let webp_pix = webp_page
        .render(&Matrix::scale(1.0, 1.0), Background::White)
        .expect("render WebP");
    let ws = webp_pix.samples();
    let widx = 8 * webp_pix.stride() + 8 * webp_pix.components();
    let (wr, wg, wb) = (ws[widx], ws[widx + 1], ws[widx + 2]);
    assert!(
        wb > 190 && wr < 70,
        "expected cobalt blue WebP pixel, got RGB({wr}, {wg}, {wb})"
    );
}

#[test]
fn native_ofd_templates_composites_arcs_rle_deltas_and_multipage_work() {
    let ofd_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:OFD xmlns:ofd="http://www.ofdspec.org/2016" DocType="OFD" Version="1.1">
  <ofd:DocBody>
    <ofd:DocInfo><ofd:Title>Multi-Page OFD</ofd:Title></ofd:DocInfo>
    <ofd:DocRoot>Doc_0/Document.xml</ofd:DocRoot>
  </ofd:DocBody>
</ofd:OFD>"#;

    let doc_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Document xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:CommonData>
    <ofd:PageArea><ofd:PhysicalBox>0 0 210 297</ofd:PhysicalBox></ofd:PageArea>
    <ofd:PublicRes>PublicRes.xml</ofd:PublicRes>
    <ofd:TemplatePage ID="5" BaseLoc="Tpls/Tpl_0/Content.xml" ZOrder="Background"/>
  </ofd:CommonData>
  <ofd:Pages>
    <ofd:Page ID="10" BaseLoc="Pages/Page_0/Content.xml"/>
    <ofd:Page ID="11" BaseLoc="Pages/Page_1/Content.xml"/>
  </ofd:Pages>
</ofd:Document>"#;

    let res_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Res xmlns:ofd="http://www.ofdspec.org/2016" BaseLoc="Res">
  <ofd:Fonts><ofd:Font ID="1" FontName="Helvetica" FamilyName="Helvetica"/></ofd:Fonts>
  <ofd:CompositeGraphicUnits>
    <ofd:CompositeGraphicUnit ID="30" Width="40" Height="20">
      <ofd:Content>
        <ofd:PathObject ID="31" Boundary="0 0 40 20" Fill="true" Stroke="true" LineWidth="0.6">
          <ofd:FillColor Value="240 200 200"/>
          <ofd:StrokeColor Value="180 20 20"/>
          <ofd:AbbreviatedData>M 10 10 A 8 8 0 1 1 26 10 A 8 8 0 1 1 10 10 C</ofd:AbbreviatedData>
        </ofd:PathObject>
      </ofd:Content>
    </ofd:CompositeGraphicUnit>
  </ofd:CompositeGraphicUnits>
</ofd:Res>"#;

    let tpl_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Page xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Content>
    <ofd:Layer ID="50" Type="Background">
      <ofd:TextObject ID="51" Boundary="10 10 100 10" Font="1" Size="4">
        <ofd:FillColor Value="120 120 120"/>
        <ofd:TextCode X="0" Y="6">TEMPLATE HEADER</ofd:TextCode>
      </ofd:TextObject>
    </ofd:Layer>
  </ofd:Content>
</ofd:Page>"#;

    let p0_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Page xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Template TemplateID="5" ZOrder="Background"/>
  <ofd:Content>
    <ofd:Layer ID="60" Type="Body">
      <ofd:TextObject ID="61" Boundary="20 40 120 12" Font="1" Size="5">
        <ofd:FillColor Value="0 0 0"/>
        <ofd:TextCode X="0" Y="7" DeltaX="g 4 3.5">ABCDE</ofd:TextCode>
      </ofd:TextObject>
      <ofd:CompositeObject ID="62" Boundary="20 60 40 20" ResourceID="30"/>
    </ofd:Layer>
  </ofd:Content>
</ofd:Page>"#;

    let p1_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Page xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Content>
    <ofd:Layer ID="70" Type="Body">
      <ofd:TextObject ID="71" Boundary="20 40 120 12" Font="1" Size="5">
        <ofd:FillColor Value="0 0 0"/>
        <ofd:TextCode X="0" Y="7">Second Page OK</ofd:TextCode>
      </ofd:TextObject>
    </ofd:Layer>
  </ofd:Content>
</ofd:Page>"#;

    let zip = build_stored_zip(&[
        ("OFD.xml", ofd_xml),
        ("Doc_0/Document.xml", doc_xml),
        ("Doc_0/PublicRes.xml", res_xml),
        ("Doc_0/Tpls/Tpl_0/Content.xml", tpl_xml),
        ("Doc_0/Pages/Page_0/Content.xml", p0_xml),
        ("Doc_0/Pages/Page_1/Content.xml", p1_xml),
    ]);

    // Test magic content sniffer too (extension deliberately ".zip" instead of ".ofd").
    let doc = Document::from_bytes(&zip, "renamed.zip").expect("OFD content sniffer should open");
    assert_eq!(doc.page_count().expect("pages"), 2);

    let p0 = doc.load_page(0).expect("page 0");
    let t0 = p0.text(None).expect("stext 0").text().expect("text 0");
    assert!(
        t0.contains("TEMPLATE HEADER"),
        "template layer missing: {t0:?}"
    );
    assert!(t0.contains("ABCDE"), "RLE DeltaX text missing: {t0:?}");
    let pix0 = p0
        .render(&Matrix::scale(1.0, 1.0), Background::White)
        .expect("render page 0");
    assert!(pix0.samples().iter().any(|&b| b < 240));

    // Verify CompositeObject (Boundary="20 60 40 20" mm -> x in ~56..170 pt, y in ~170..227 pt)
    // actually rendered its <ofd:Content> crimson-stroked arc path.
    let s0 = pix0.samples();
    let stride0 = pix0.stride();
    let comp0 = pix0.components();
    let w0 = usize::try_from(pix0.width()).expect("width fits usize");
    let h0 = usize::try_from(pix0.height()).expect("height fits usize");
    let x_start = 56usize.min(w0);
    let x_end = 171usize.min(w0);
    let y_start = 170usize.min(h0);
    let y_end = 228usize.min(h0);
    let mut has_crimson_in_composite = false;
    for y in y_start..y_end {
        for x in x_start..x_end {
            let idx = y * stride0 + x * comp0;
            let (r, b) = (s0[idx], s0[idx + 2]);
            if r > 140 && b < 80 {
                has_crimson_in_composite = true;
                break;
            }
        }
        if has_crimson_in_composite {
            break;
        }
    }
    assert!(
        has_crimson_in_composite,
        "CompositeGraphicUnit <ofd:Content> crimson arc was not rendered in composite region"
    );

    let p1 = doc.load_page(1).expect("page 1");
    let t1 = p1.text(None).expect("stext 1").text().expect("text 1");
    assert!(t1.contains("Second Page OK"), "page 2 text missing: {t1:?}");
}

#[test]
fn ofd_dashed_path_display_list_retains_valid_stroke_state() {
    let ofd_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:OFD xmlns:ofd="http://www.ofdspec.org/2016" DocType="OFD" Version="1.1">
  <ofd:DocBody>
    <ofd:DocRoot>Doc_0/Document.xml</ofd:DocRoot>
  </ofd:DocBody>
</ofd:OFD>"#;

    let doc_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Document xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:CommonData>
    <ofd:PageArea><ofd:PhysicalBox>0 0 100 100</ofd:PhysicalBox></ofd:PageArea>
  </ofd:CommonData>
  <ofd:Pages>
    <ofd:Page ID="1" BaseLoc="Pages/Page_0/Content.xml"/>
  </ofd:Pages>
</ofd:Document>"#;

    let p0_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Page xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Content>
    <ofd:Layer ID="2" Type="Body">
      <ofd:PathObject ID="3" Boundary="10 10 80 80" Fill="false" Stroke="true" LineWidth="1.2" DashPattern="3 1 2 1 4 1 2 1 3 1 2 1 4 1 2 1">
        <ofd:StrokeColor Value="20 30 200"/>
        <ofd:AbbreviatedData>M 0 40 L 80 40</ofd:AbbreviatedData>
      </ofd:PathObject>
    </ofd:Layer>
  </ofd:Content>
</ofd:Page>"#;

    let zip = build_stored_zip(&[
        ("OFD.xml", ofd_xml),
        ("Doc_0/Document.xml", doc_xml),
        ("Doc_0/Pages/Page_0/Content.xml", p0_xml),
    ]);

    let doc = Document::from_bytes(&zip, "dashed.ofd").expect("open dashed OFD");
    let page = doc.load_page(0).expect("load dashed page");
    // Recording into a DisplayList forces fz_keep_stroke_state to retain the stroke state beyond ofd_run_page.
    let list = page.display_list(None).expect("record display list");
    let pix = list
        .render(&Matrix::scale(1.0, 1.0), Background::White)
        .expect("render dashed display list");
    let has_blue = pix
        .samples()
        .chunks_exact(pix.components())
        .any(|px| px[2] > 140 && px[2] > px[0].saturating_add(60));
    assert!(
        has_blue,
        "dashed OFD path should render blue strokes from DisplayList"
    );
}

#[test]
fn patches_0001_to_0007_all_corpus_formats_and_multithreaded_render_succeed() {
    let dir = corpus_dir();
    let files = [
        "acroform-fields.pdf",
        "base14-outline-annot.pdf",
        "formats.cbz",
        "formats.epub",
        "formats.fb2",
        "formats.html",
        "formats.md",
        "formats.mobi",
        "formats.png",
        "formats.svg",
        "formats.xps",
        "heavy-vector.pdf",
        "rtl-arabic-biditest.pdf",
        "ten-page-paper.pdf",
        "zlib-manual.pdf",
    ];

    for name in files {
        let path = dir.join(name);
        let doc = Document::open(&path).unwrap_or_else(|e| panic!("open {name}: {e}"));
        let pages = doc
            .page_count()
            .unwrap_or_else(|e| panic!("pages {name}: {e}"));
        assert!(pages >= 1, "{name} should have >= 1 page");
        let page = doc
            .load_page(0)
            .unwrap_or_else(|e| panic!("load p0 {name}: {e}"));
        let pix = page
            .render(&Matrix::scale(0.5, 0.5), Background::White)
            .unwrap_or_else(|e| panic!("render {name}: {e}"));
        assert!(pix.width() > 0 && pix.height() > 0, "{name} empty pixmap");
    }

    // Patch 0003: Verify RTL ViewerPreferences (/Direction /R2L) AND real Arabic BiDi text extraction.
    let rtl_doc = Document::open(dir.join("rtl-arabic-biditest.pdf")).expect("open RTL PDF");
    assert!(
        rtl_doc.reads_right_to_left().expect("rtl flag"),
        "expected rtl-arabic-biditest.pdf to report R2L reading direction"
    );
    let arabic_font_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .join("vendor/mupdf/resources/fonts/noto/NotoNaskhArabic-Regular.otf");
    assert!(
        arabic_font_path.is_file(),
        "vendored Arabic font missing: {}",
        arabic_font_path.display()
    );
    let arabic_font_url = arabic_font_path.to_string_lossy().replace('\\', "/");
    let arabic_css = format!(
        "@font-face {{ font-family: \"TestArabic\"; src: url(\"{arabic_font_url}\"); }}\n\
         body {{ font-family: \"TestArabic\", \"Segoe UI\", \"Arial\", sans-serif; }}"
    );
    let arabic_pdf = html_to_a4_pdf(
        "<html dir=\"rtl\" lang=\"ar\"><body><p>مرحبا بالعالم</p></body></html>",
        &arabic_css,
        14.0,
    )
    .expect("render Arabic RTL HTML to A4 PDF");
    let arabic_doc = Document::from_bytes(&arabic_pdf, "arabic.pdf").expect("open Arabic PDF");
    let arabic_text = arabic_doc
        .load_page(0)
        .expect("arabic p0")
        .text(None)
        .expect("arabic stext")
        .text()
        .expect("arabic text");
    assert!(
        arabic_text
            .chars()
            .any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)),
        "expected Arabic script characters from RTL HTML->PDF extraction, got: {arabic_text:?}"
    );

    // Patch 0001: Multi-threaded HarfBuzz + MuPDF rendering stress across 4 threads.
    let mut handles = Vec::new();
    for tid in 0..4 {
        let p = dir.join(if tid % 2 == 0 {
            "formats.epub"
        } else {
            "zlib-manual.pdf"
        });
        handles.push(thread::spawn(move || {
            let doc = Document::open(&p).expect("thread open");
            let count = doc.page_count().expect("thread count").min(4);
            for i in 0..count {
                let page = doc.load_page(i).expect("thread page");
                let pix = page
                    .render(&Matrix::scale(0.5, 0.5), Background::White)
                    .expect("thread render");
                assert!(pix.width() > 0 && pix.height() > 0);
            }
        }));
    }
    for h in handles {
        h.join().expect("render worker thread panicked");
    }
}

#[test]
fn patches_0005_0006_0007_html_css_transform_svg_rgba_textpath_and_hyphenation() {
    // Patch 0007: SVG with .class CSS, rgba() alpha, and <textPath>.
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="100" viewBox="0 0 240 100">
  <defs>
    <style>.accent { fill: rgba(20, 90, 210, 0.85); }</style>
    <path id="curve" d="M 10 70 Q 120 10 230 70"/>
  </defs>
  <rect class="accent" x="10" y="10" width="80" height="30"/>
  <text font-size="14" fill="rgba(180, 20, 30, 0.9)">
    <textPath href="#curve">Curved SVG TextPath</textPath>
  </text>
</svg>"##;
    let svg_doc = Document::from_bytes(svg, "styled.svg").expect("open styled SVG");
    let svg_page = svg_doc.load_page(0).expect("svg p0");
    let svg_pix = svg_page
        .render(&Matrix::scale(1.0, 1.0), Background::White)
        .expect("render styled SVG");
    // Verify the .accent rect pixel at (30, 25) is actually blue-tinted (not black fallback!).
    let s = svg_pix.samples();
    let idx = 25 * svg_pix.stride() + 30 * svg_pix.components();
    let (r, _g, b) = (s[idx], s[idx + 1], s[idx + 2]);
    assert!(
        b > 160 && b > r + 80,
        "SVG .class + rgba() fill should render blue, got RGB({r}, {}, {b})",
        s[idx + 1]
    );

    // Patch 0005 & 0006: HTML with CSS transform, user !important override, justified Knuth-Plass + hyphenation.
    let html = r#"<!doctype html><html lang="en"><head><style>
      body { font-family: serif; text-align: justify; hyphens: auto; }
      .scaled { transform: scale(0.5); transform-origin: 0 0; color: #111; }
    </style></head><body>
      <div class="scaled"><p>Electroencephalographically speaking, disproportionate internationalization and characterization require extraordinarily consistent typographical justification across narrow columns.</p></div>
    </body></html>"#;
    let pdf = html_to_a4_pdf(html, "", 12.0).expect("html_to_a4_pdf with transform + hyphenation");
    let pdf_doc = Document::from_bytes(&pdf, "application/pdf").expect("open generated PDF");
    assert_eq!(pdf_doc.page_count().expect("pages"), 1);
    let txt = pdf_doc
        .load_page(0)
        .expect("p0")
        .text(None)
        .expect("stext")
        .text()
        .expect("text");
    assert!(
        txt.contains("typographical"),
        "missing justified text: {txt:?}"
    );

    // Patch 0005: User-stylesheet !important override on HTML reflowable doc.
    let mut rdoc = Document::from_bytes(
        b"<html><body><p style=\"color: #000000;\">User override test</p></body></html>",
        "override.html",
    )
    .expect("open html");
    rdoc.set_reflow_style(&ReflowStyle {
        use_document_css: true,
        user_css: Some("p { color: #cc1122 !important; }".into()),
        ..ReflowStyle::default()
    })
    .expect("set user css");
    rdoc.reflow(
        Reflow {
            width: 300.0,
            height: 200.0,
            font_size: 16.0,
        },
        None,
    )
    .expect("reflow");
    let rpix = rdoc
        .load_page(0)
        .expect("p0")
        .render(&Matrix::scale(1.0, 1.0), Background::White)
        .expect("render");
    let has_red = rpix.samples().chunks_exact(rpix.components()).any(|px| {
        px[0] > 140 && px[0] > px[1].saturating_add(60) && px[0] > px[2].saturating_add(60)
    });
    assert!(
        has_red,
        "user stylesheet !important red color did not override inline style"
    );
}

#[test]
fn external_annotations_without_nm_can_be_recolored_and_deleted() {
    // Minimal PDF with two indirect Highlight annotations that omit the optional /NM entry
    // (as written by third-party PDF editors).
    let pdf = b"%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R 5 0 R] >> endobj\n\
4 0 obj << /Type /Annot /Subtype /Highlight /Rect [72 700 220 720] /QuadPoints [72 720 220 720 72 700 220 700] /C [1 1 0] >> endobj\n\
5 0 obj << /Type /Annot /Subtype /Highlight /Rect [72 660 220 680] /QuadPoints [72 680 220 680 72 660 220 660] /C [0 1 0] >> endobj\n\
xref\n0 6\n\
0000000000 65535 f \n\
0000000009 00000 n \n\
0000000058 00000 n \n\
0000000115 00000 n \n\
0000000202 00000 n \n\
0000000334 00000 n \n\
trailer << /Size 6 /Root 1 0 R >>\nstartxref\n466\n%%EOF\n";

    let mut doc = Document::from_bytes(pdf, "application/pdf").expect("open PDF");
    let annots: Vec<ecclesia_mupdf::AnnotData> = doc
        .load_page(0)
        .expect("load p0")
        .annots()
        .expect("annots")
        .into_iter()
        .map(|a| a.data().expect("annot data"))
        .collect();
    assert_eq!(annots.len(), 2, "expected 2 annotations without /NM");
    assert!(
        annots[0].id.starts_with("__ex_obj_") && annots[1].id.starts_with("__ex_obj_"),
        "expected synthetic object ids, got {:?} and {:?}",
        annots[0].id,
        annots[1].id
    );
    assert_ne!(
        annots[0].id, annots[1].id,
        "annotations without /NM must get distinct ids"
    );

    // Recolor the second annotation (previously failed with "an annotation is named by its id").
    let mut updated = annots[1].clone();
    updated.color = vec![0.0, 0.2, 1.0];
    doc.operation("recolor", |edit| edit.update_annot(0, &updated))
        .expect("recoloring /NM-less annotation should succeed");

    let after: Vec<ecclesia_mupdf::AnnotData> = doc
        .load_page(0)
        .expect("reload p0")
        .annots()
        .expect("annots")
        .into_iter()
        .map(|a| a.data().expect("annot data"))
        .collect();
    assert_eq!(after.len(), 2);
    let second = after
        .iter()
        .find(|a| a.id == updated.id)
        .expect("recolored annotation keeps its id");
    let col = &second.color;
    assert!(
        col.len() == 3 && col[0] < 0.05 && (col[2] - 1.0).abs() < 0.05,
        "unexpected recolored color: {col:?}"
    );

    // Delete the first annotation directly while it still has no /NM in the PDF.
    doc.operation("delete", |edit| edit.delete_annot(0, &annots[0].id))
        .expect("deleting /NM-less annotation should succeed");
    assert_eq!(
        doc.load_page(0)
            .expect("p0")
            .annots()
            .expect("annots")
            .len(),
        1
    );
}
