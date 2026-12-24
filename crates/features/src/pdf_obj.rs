//! Clean-room ISO 32000 PDF object-graph reader, mutator, and clean serializer
//! shared internally across `ecclesia-features` pro engines.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;

/// Minimal PDF value AST for ISO 32000 object manipulation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PdfVal {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Name(String),
    Str(Vec<u8>),
    HexStr(Vec<u8>),
    Array(Vec<PdfVal>),
    Dict(BTreeMap<String, PdfVal>),
    Ref(u32, u16),
    Stream {
        dict: BTreeMap<String, PdfVal>,
        data: Vec<u8>,
    },
}

impl PdfVal {
    pub(crate) fn as_name(&self) -> Option<&str> {
        match self {
            Self::Name(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub(crate) fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            Self::Real(f) => Some(*f as i64),
            _ => None,
        }
    }

    pub(crate) fn as_f32(&self) -> Option<f32> {
        match self {
            Self::Int(n) => Some(*n as f32),
            Self::Real(f) => Some(*f as f32),
            _ => None,
        }
    }

    pub(crate) fn as_ref_id(&self) -> Option<u32> {
        match self {
            Self::Ref(id, _) => Some(*id),
            _ => None,
        }
    }

    pub(crate) fn as_dict(&self) -> Option<&BTreeMap<String, PdfVal>> {
        match self {
            Self::Dict(d) | Self::Stream { dict: d, .. } => Some(d),
            _ => None,
        }
    }

    pub(crate) fn as_array(&self) -> Option<&[PdfVal]> {
        match self {
            Self::Array(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    pub(crate) fn as_text(&self) -> Option<String> {
        let bytes = match self {
            Self::Str(b) | Self::HexStr(b) => b.as_slice(),
            _ => return None,
        };
        if bytes.starts_with(&[0xFE, 0xFF]) {
            let units: Vec<u16> = bytes[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .collect();
            Some(String::from_utf16_lossy(&units))
        } else if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            Some(String::from_utf8_lossy(&bytes[3..]).into_owned())
        } else {
            Some(String::from_utf8_lossy(bytes).into_owned())
        }
    }

    pub(crate) fn as_rect(&self) -> Option<[f32; 4]> {
        let arr = self.as_array()?;
        if arr.len() < 4 {
            return None;
        }
        Some([
            arr[0].as_f32()?,
            arr[1].as_f32()?,
            arr[2].as_f32()?,
            arr[3].as_f32()?,
        ])
    }
}

/// Mutable in-memory ISO 32000 object store.
#[derive(Debug, Clone)]
pub(crate) struct PdfStore {
    pub(crate) objects: BTreeMap<u32, PdfVal>,
    pub(crate) root_id: u32,
    pub(crate) info_id: Option<u32>,
    next_id: u32,
}

impl PdfStore {
    /// Parses a PDF byte slice into an editable object store (supports classic xref,
    /// PDF 1.5 `/XRef` streams, `/ObjStm` compressed object streams, and raw object fallback).
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self, String> {
        if !bytes.windows(5).take(1024).any(|w| w == b"%PDF-") {
            return Err("missing %PDF- header".to_owned());
        }

        let mut objects: BTreeMap<u32, PdfVal> = BTreeMap::new();
        let mut root_id: Option<u32> = None;
        let mut info_id: Option<u32> = None;

        // 1. Scan all top-level indirect objects `N G obj ... endobj` in file order
        //    so later incremental updates naturally supersede earlier object revisions.
        let mut pos = 0usize;
        while pos < bytes.len() {
            if let Some((obj_id, obj_val, next_pos)) = scan_next_indirect_obj(bytes, pos) {
                if let PdfVal::Stream { dict, data } = &obj_val {
                    let typ = dict.get("Type").and_then(PdfVal::as_name);
                    if typ == Some("XRef") {
                        if let Some(r) = dict.get("Root").and_then(PdfVal::as_ref_id) {
                            root_id = Some(r);
                        }
                        if let Some(i) = dict.get("Info").and_then(PdfVal::as_ref_id) {
                            info_id = Some(i);
                        }
                    } else if typ == Some("ObjStm")
                        && let Ok(unpacked) = unpack_objstm(dict, data)
                    {
                        for (cid, cval) in unpacked {
                            objects.insert(cid, cval);
                        }
                    }
                }
                objects.insert(obj_id, obj_val);
                pos = next_pos;
            } else {
                break;
            }
        }

        // 2. Scan classic `trailer << ... >>` dictionaries (last one wins).
        let mut tpos = 0usize;
        while let Some(rel) = find_bytes(&bytes[tpos..], b"trailer") {
            let abs = tpos + rel + 7;
            let mut parser = Parser::new(bytes, abs);
            if let Some(PdfVal::Dict(td)) = parser.parse_val() {
                if let Some(r) = td.get("Root").and_then(PdfVal::as_ref_id) {
                    root_id = Some(r);
                }
                if let Some(i) = td.get("Info").and_then(PdfVal::as_ref_id) {
                    info_id = Some(i);
                }
            }
            tpos = abs;
        }

        // Fallback: locate `/Type /Catalog` object if trailer was absent or malformed.
        let root_id = root_id
            .or_else(|| {
                objects.iter().find_map(|(&id, v)| {
                    (v.as_dict()?.get("Type").and_then(PdfVal::as_name) == Some("Catalog"))
                        .then_some(id)
                })
            })
            .ok_or_else(|| "PDF catalog (/Root) not found".to_owned())?;

        // Drop meta-objects (/XRef, /ObjStm) so clean rewrites never emit stale cross-ref streams.
        let meta_ids: Vec<u32> = objects
            .iter()
            .filter_map(|(&id, v)| match v {
                PdfVal::Stream { dict, .. }
                    if matches!(
                        dict.get("Type").and_then(PdfVal::as_name),
                        Some("XRef" | "ObjStm")
                    ) =>
                {
                    Some(id)
                }
                _ => None,
            })
            .collect();
        for mid in meta_ids {
            objects.remove(&mid);
        }

        let next_id = objects.keys().copied().max().unwrap_or(0) + 1;
        Ok(Self {
            objects,
            root_id,
            info_id,
            next_id,
        })
    }

    pub(crate) fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub(crate) fn get(&self, id: u32) -> Option<&PdfVal> {
        self.objects.get(&id)
    }

    pub(crate) fn get_dict(&self, id: u32) -> Option<BTreeMap<String, PdfVal>> {
        self.objects.get(&id)?.as_dict().cloned()
    }

    pub(crate) fn resolve<'a>(&'a self, val: &'a PdfVal) -> Option<&'a PdfVal> {
        let mut cur = val;
        for _ in 0..8 {
            if let PdfVal::Ref(id, _) = cur {
                cur = self.objects.get(id)?;
            } else {
                return Some(cur);
            }
        }
        Some(cur)
    }

    pub(crate) fn set(&mut self, id: u32, val: PdfVal) {
        if id >= self.next_id {
            self.next_id = id + 1;
        }
        self.objects.insert(id, val);
    }

    pub(crate) fn remove(&mut self, id: u32) {
        self.objects.remove(&id);
    }

    /// Returns ordered page object IDs by walking `/Root -> /Pages -> /Kids`.
    pub(crate) fn page_ids(&self) -> Result<Vec<u32>, String> {
        let catalog = self
            .get_dict(self.root_id)
            .ok_or_else(|| "catalog dict missing".to_owned())?;
        let pages_id = catalog
            .get("Pages")
            .and_then(PdfVal::as_ref_id)
            .ok_or_else(|| "catalog /Pages missing".to_owned())?;
        let mut out = Vec::new();
        let mut visited = BTreeSet::new();
        self.collect_pages(pages_id, &mut visited, &mut out);
        Ok(out)
    }

    fn collect_pages(&self, node_id: u32, visited: &mut BTreeSet<u32>, out: &mut Vec<u32>) {
        if !visited.insert(node_id) {
            return;
        }
        let Some(dict) = self.get_dict(node_id) else {
            return;
        };
        match dict.get("Type").and_then(PdfVal::as_name) {
            Some("Page") => out.push(node_id),
            Some("Pages") => {
                if let Some(kids) = dict
                    .get("Kids")
                    .and_then(|v| self.resolve(v))
                    .and_then(PdfVal::as_array)
                {
                    for kid in kids {
                        if let Some(kid_id) = kid.as_ref_id() {
                            self.collect_pages(kid_id, visited, out);
                        }
                    }
                }
            }
            _ => {
                if dict.contains_key("Kids")
                    && let Some(kids) = dict
                        .get("Kids")
                        .and_then(|v| self.resolve(v))
                        .and_then(PdfVal::as_array)
                {
                    for kid in kids {
                        if let Some(kid_id) = kid.as_ref_id() {
                            self.collect_pages(kid_id, visited, out);
                        }
                    }
                } else if dict.contains_key("MediaBox") || dict.contains_key("Contents") {
                    out.push(node_id);
                }
            }
        }
    }

    /// Returns the inherited `/MediaBox` `[x0, y0, x1, y1]` for `page_id`.
    pub(crate) fn effective_media_box(&self, page_id: u32) -> [f32; 4] {
        let mut cur = Some(page_id);
        for _ in 0..16 {
            let Some(id) = cur else {
                break;
            };
            let Some(dict) = self.get_dict(id) else {
                break;
            };
            if let Some(rect) = dict
                .get("MediaBox")
                .and_then(|v| self.resolve(v))
                .and_then(PdfVal::as_rect)
            {
                return rect;
            }
            cur = dict.get("Parent").and_then(PdfVal::as_ref_id);
        }
        [0.0, 0.0, 612.0, 792.0]
    }

    /// Appends an overlay content stream onto `page_id` and ensures standard `/Helv` font resource exists.
    pub(crate) fn append_overlay_stream(
        &mut self,
        page_id: u32,
        overlay_ops: &[u8],
        ensure_helv_font: bool,
    ) -> Result<(), String> {
        let mut page_dict = self
            .get_dict(page_id)
            .ok_or_else(|| format!("page object {page_id} not found"))?;

        if ensure_helv_font {
            let helv_id = self.alloc_id();
            let mut helv = BTreeMap::new();
            helv.insert("Type".into(), PdfVal::Name("Font".into()));
            helv.insert("Subtype".into(), PdfVal::Name("Type1".into()));
            helv.insert("BaseFont".into(), PdfVal::Name("Helvetica".into()));
            helv.insert("Encoding".into(), PdfVal::Name("WinAnsiEncoding".into()));
            self.set(helv_id, PdfVal::Dict(helv));

            let mut res = page_dict
                .get("Resources")
                .and_then(|v| self.resolve(v))
                .and_then(PdfVal::as_dict)
                .cloned()
                .unwrap_or_default();
            let mut fonts = res
                .get("Font")
                .and_then(|v| self.resolve(v))
                .and_then(PdfVal::as_dict)
                .cloned()
                .unwrap_or_default();
            fonts
                .entry("Helv".into())
                .or_insert(PdfVal::Ref(helv_id, 0));
            res.insert("Font".into(), PdfVal::Dict(fonts));
            page_dict.insert("Resources".into(), PdfVal::Dict(res));
        }

        let overlay_id = self.alloc_id();
        let compressed = flate_compress(overlay_ops)?;
        let mut stm_dict = BTreeMap::new();
        stm_dict.insert("Filter".into(), PdfVal::Name("FlateDecode".into()));
        stm_dict.insert("Length".into(), PdfVal::Int(compressed.len() as i64));
        self.set(
            overlay_id,
            PdfVal::Stream {
                dict: stm_dict,
                data: compressed,
            },
        );

        let mut content_refs = Vec::new();
        if let Some(existing) = page_dict.get("Contents").cloned() {
            match existing {
                PdfVal::Ref(cid, g) => {
                    if let Some(PdfVal::Array(arr)) = self.get(cid).cloned() {
                        content_refs.extend(arr);
                    } else {
                        content_refs.push(PdfVal::Ref(cid, g));
                    }
                }
                PdfVal::Array(arr) => content_refs.extend(arr),
                _ => {}
            }
        }
        // Wrap existing content with q / Q safety stream so graphics state never leaks into overlay.
        if !content_refs.is_empty() {
            let q_push_id = self.alloc_id();
            let q_pop_id = self.alloc_id();
            self.set(q_push_id, raw_stream(b"q\n"));
            self.set(q_pop_id, raw_stream(b"\nQ\n"));
            let mut wrapped = Vec::with_capacity(content_refs.len() + 3);
            wrapped.push(PdfVal::Ref(q_push_id, 0));
            wrapped.extend(content_refs);
            wrapped.push(PdfVal::Ref(q_pop_id, 0));
            wrapped.push(PdfVal::Ref(overlay_id, 0));
            page_dict.insert("Contents".into(), PdfVal::Array(wrapped));
        } else {
            page_dict.insert("Contents".into(), PdfVal::Ref(overlay_id, 0));
        }

        self.set(page_id, PdfVal::Dict(page_dict));
        Ok(())
    }

    /// Serializes the full object store to a clean, standards-compliant PDF 1.7 byte vector.
    pub(crate) fn save_clean(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16_384);
        out.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");

        let max_id = self.objects.keys().copied().max().unwrap_or(0);
        let size = max_id + 1;
        let mut offsets: BTreeMap<u32, usize> = BTreeMap::new();

        for (&id, val) in &self.objects {
            offsets.insert(id, out.len());
            out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
            serialize_val(val, &mut out);
            out.extend_from_slice(b"\nendobj\n");
        }

        let xref_offset = out.len();
        out.extend_from_slice(format!("xref\n0 {size}\n").as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for id in 1..size {
            if let Some(&off) = offsets.get(&id) {
                out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
            } else {
                out.extend_from_slice(b"0000000000 65535 f \n");
            }
        }

        let mut trailer = BTreeMap::new();
        trailer.insert("Size".into(), PdfVal::Int(i64::from(size)));
        trailer.insert("Root".into(), PdfVal::Ref(self.root_id, 0));
        if let Some(info_id) = self.info_id
            && self.objects.contains_key(&info_id)
        {
            trailer.insert("Info".into(), PdfVal::Ref(info_id, 0));
        }

        out.extend_from_slice(b"trailer\n");
        serialize_val(&PdfVal::Dict(trailer), &mut out);
        out.extend_from_slice(format!("\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes());
        out
    }
}

/// Builds a clean multi-page PDF from `(width_px, height_px, width_pt, height_pt, rgb8_bytes)` tuples.
pub(crate) fn build_raster_pdf(pages: &[(u32, u32, f32, f32, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut store = PdfStore {
        objects: BTreeMap::new(),
        root_id: 1,
        info_id: None,
        next_id: 3,
    };

    let mut page_refs = Vec::with_capacity(pages.len());
    for &(w_px, h_px, w_pt, h_pt, ref rgb) in pages {
        let img_id = store.alloc_id();
        let compressed = flate_compress(rgb)?;
        let mut img_dict = BTreeMap::new();
        img_dict.insert("Type".into(), PdfVal::Name("XObject".into()));
        img_dict.insert("Subtype".into(), PdfVal::Name("Image".into()));
        img_dict.insert("Width".into(), PdfVal::Int(i64::from(w_px)));
        img_dict.insert("Height".into(), PdfVal::Int(i64::from(h_px)));
        img_dict.insert("ColorSpace".into(), PdfVal::Name("DeviceRGB".into()));
        img_dict.insert("BitsPerComponent".into(), PdfVal::Int(8));
        img_dict.insert("Filter".into(), PdfVal::Name("FlateDecode".into()));
        img_dict.insert("Length".into(), PdfVal::Int(compressed.len() as i64));
        store.set(
            img_id,
            PdfVal::Stream {
                dict: img_dict,
                data: compressed,
            },
        );

        let content_id = store.alloc_id();
        let content_str = format!("q\n{w_pt:.2} 0 0 {h_pt:.2} 0 0 cm\n/Im0 Do\nQ\n");
        store.set(content_id, raw_stream(content_str.as_bytes()));

        let page_id = store.alloc_id();
        let mut xobj = BTreeMap::new();
        xobj.insert("Im0".into(), PdfVal::Ref(img_id, 0));
        let mut res = BTreeMap::new();
        res.insert("XObject".into(), PdfVal::Dict(xobj));

        let mut page_dict = BTreeMap::new();
        page_dict.insert("Type".into(), PdfVal::Name("Page".into()));
        page_dict.insert("Parent".into(), PdfVal::Ref(2, 0));
        page_dict.insert(
            "MediaBox".into(),
            PdfVal::Array(vec![
                PdfVal::Real(0.0),
                PdfVal::Real(0.0),
                PdfVal::Real(f64::from(w_pt)),
                PdfVal::Real(f64::from(h_pt)),
            ]),
        );
        page_dict.insert("Resources".into(), PdfVal::Dict(res));
        page_dict.insert("Contents".into(), PdfVal::Ref(content_id, 0));
        store.set(page_id, PdfVal::Dict(page_dict));
        page_refs.push(PdfVal::Ref(page_id, 0));
    }

    let mut pages_dict = BTreeMap::new();
    pages_dict.insert("Type".into(), PdfVal::Name("Pages".into()));
    pages_dict.insert("Count".into(), PdfVal::Int(page_refs.len() as i64));
    pages_dict.insert("Kids".into(), PdfVal::Array(page_refs));
    store.set(2, PdfVal::Dict(pages_dict));

    let mut catalog = BTreeMap::new();
    catalog.insert("Type".into(), PdfVal::Name("Catalog".into()));
    catalog.insert("Pages".into(), PdfVal::Ref(2, 0));
    store.set(1, PdfVal::Dict(catalog));

    Ok(store.save_clean())
}

pub(crate) fn raw_stream(data: &[u8]) -> PdfVal {
    let mut dict = BTreeMap::new();
    dict.insert("Length".into(), PdfVal::Int(data.len() as i64));
    PdfVal::Stream {
        dict,
        data: data.to_vec(),
    }
}

pub(crate) fn flate_compress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data)
        .map_err(|e| format!("flate write error: {e}"))?;
    enc.finish().map_err(|e| format!("flate finish error: {e}"))
}

pub(crate) fn escape_pdf_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            c if c.is_ascii() => out.push(c),
            _ => out.push('?'),
        }
    }
    out
}

pub(crate) fn serialize_val(val: &PdfVal, out: &mut Vec<u8>) {
    match val {
        PdfVal::Null => out.extend_from_slice(b"null"),
        PdfVal::Bool(true) => out.extend_from_slice(b"true"),
        PdfVal::Bool(false) => out.extend_from_slice(b"false"),
        PdfVal::Int(n) => out.extend_from_slice(n.to_string().as_bytes()),
        PdfVal::Real(r) => {
            if r.fract().abs() < 1e-6 && r.abs() < 1e12 {
                out.extend_from_slice(format!("{r:.0}").as_bytes());
            } else {
                out.extend_from_slice(format!("{r:.4}").as_bytes());
            }
        }
        PdfVal::Name(name) => {
            out.push(b'/');
            for &b in name.as_bytes() {
                if b <= 0x20 || b >= 0x7F || b"#()<>[]{}/%".contains(&b) {
                    out.extend_from_slice(format!("#{b:02X}").as_bytes());
                } else {
                    out.push(b);
                }
            }
        }
        PdfVal::Str(bytes) => {
            out.push(b'(');
            for &b in bytes {
                match b {
                    b'\\' => out.extend_from_slice(b"\\\\"),
                    b'(' => out.extend_from_slice(b"\\("),
                    b')' => out.extend_from_slice(b"\\)"),
                    b'\r' => out.extend_from_slice(b"\\r"),
                    b'\n' => out.extend_from_slice(b"\\n"),
                    other => out.push(other),
                }
            }
            out.push(b')');
        }
        PdfVal::HexStr(bytes) => {
            out.push(b'<');
            let mut hex = String::with_capacity(bytes.len() * 2);
            for &b in bytes {
                let _ = write!(hex, "{b:02X}");
            }
            out.extend_from_slice(hex.as_bytes());
            out.push(b'>');
        }
        PdfVal::Ref(id, gen_num) => {
            out.extend_from_slice(format!("{id} {gen_num} R").as_bytes());
        }
        PdfVal::Array(arr) => {
            out.push(b'[');
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(b' ');
                }
                serialize_val(item, out);
            }
            out.push(b']');
        }
        PdfVal::Dict(dict) => {
            out.extend_from_slice(b"<< ");
            for (k, v) in dict {
                serialize_val(&PdfVal::Name(k.clone()), out);
                out.push(b' ');
                serialize_val(v, out);
                out.push(b' ');
            }
            out.extend_from_slice(b">>");
        }
        PdfVal::Stream { dict, data } => {
            let mut patched = dict.clone();
            patched.insert("Length".into(), PdfVal::Int(data.len() as i64));
            serialize_val(&PdfVal::Dict(patched), out);
            out.extend_from_slice(b"\nstream\n");
            out.extend_from_slice(data);
            out.extend_from_slice(b"\nendstream");
        }
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn scan_next_indirect_obj(bytes: &[u8], mut pos: usize) -> Option<(u32, PdfVal, usize)> {
    while pos < bytes.len() {
        // Find `" obj"` preceded by two unsigned integers.
        let rel = find_bytes(&bytes[pos..], b" obj")?;
        let obj_kw = pos + rel;
        let after_kw = obj_kw + 4;
        if after_kw < bytes.len()
            && !bytes[after_kw].is_ascii_whitespace()
            && !matches!(bytes[after_kw], b'<' | b'[' | b'/' | b'(' | b'%')
        {
            pos = after_kw;
            continue;
        }
        // Backtrack over generation number and object id.
        let line_start = bytes[..obj_kw]
            .iter()
            .rposition(|&b| b == b'\n' || b == b'\r')
            .map_or(0, |i| i + 1);
        let header = std::str::from_utf8(&bytes[line_start..obj_kw])
            .ok()
            .unwrap_or("")
            .trim();
        let mut parts = header.split_whitespace();
        let Some(id_str) = parts.next() else {
            pos = after_kw;
            continue;
        };
        let Some(gen_str) = parts.next() else {
            pos = after_kw;
            continue;
        };
        if parts.next().is_some() {
            pos = after_kw;
            continue;
        }
        let (Ok(obj_id), Ok(_gen_num)) = (id_str.parse::<u32>(), gen_str.parse::<u16>()) else {
            pos = after_kw;
            continue;
        };

        let mut parser = Parser::new(bytes, after_kw);
        let Some(val) = parser.parse_val() else {
            pos = after_kw;
            continue;
        };
        parser.skip_ws_and_comments();

        let (final_val, next_pos) = match val {
            PdfVal::Dict(dict) if bytes[parser.pos..].starts_with(b"stream") => {
                let mut s_start = parser.pos + 6;
                if bytes.get(s_start) == Some(&b'\r') && bytes.get(s_start + 1) == Some(&b'\n') {
                    s_start += 2;
                } else if matches!(bytes.get(s_start), Some(b'\n' | b'\r')) {
                    s_start += 1;
                }
                let declared_len = dict
                    .get("Length")
                    .and_then(PdfVal::as_i64)
                    .and_then(|n| usize::try_from(n).ok());
                let (data, end_after_stream) = if let Some(len) = declared_len
                    && s_start + len <= bytes.len()
                    && find_bytes(
                        &bytes[s_start + len..(s_start + len + 24).min(bytes.len())],
                        b"endstream",
                    )
                    .is_some()
                {
                    let d = bytes[s_start..s_start + len].to_vec();
                    let end_kw = find_bytes(&bytes[s_start + len..], b"endstream")
                        .map_or(s_start + len, |r| s_start + len + r + 9);
                    (d, end_kw)
                } else if let Some(end_rel) = find_bytes(&bytes[s_start..], b"endstream") {
                    let mut end = s_start + end_rel;
                    if end > s_start && bytes[end - 1] == b'\n' {
                        end -= 1;
                        if end > s_start && bytes[end - 1] == b'\r' {
                            end -= 1;
                        }
                    }
                    (bytes[s_start..end].to_vec(), s_start + end_rel + 9)
                } else {
                    (Vec::new(), bytes.len())
                };
                let after_endobj = find_bytes(&bytes[end_after_stream..], b"endobj")
                    .map_or(end_after_stream, |r| end_after_stream + r + 6);
                (PdfVal::Stream { dict, data }, after_endobj)
            }
            other => {
                let after_endobj = find_bytes(&bytes[parser.pos..], b"endobj")
                    .map_or(parser.pos, |r| parser.pos + r + 6);
                (other, after_endobj)
            }
        };
        return Some((obj_id, final_val, next_pos));
    }
    None
}

fn unpack_objstm(
    dict: &BTreeMap<String, PdfVal>,
    data: &[u8],
) -> Result<Vec<(u32, PdfVal)>, String> {
    let n = dict
        .get("N")
        .and_then(PdfVal::as_i64)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| "ObjStm missing /N".to_owned())?;
    let first = dict
        .get("First")
        .and_then(PdfVal::as_i64)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| "ObjStm missing /First".to_owned())?;

    let decoded = if dict.get("Filter").and_then(PdfVal::as_name) == Some("FlateDecode") {
        let mut dec = ZlibDecoder::new(data);
        let mut buf = Vec::new();
        dec.read_to_end(&mut buf)
            .map_err(|e| format!("ObjStm flate decode failed: {e}"))?;
        buf
    } else {
        data.to_vec()
    };

    if first > decoded.len() {
        return Err("ObjStm /First out of bounds".to_owned());
    }
    let header_str = std::str::from_utf8(&decoded[..first]).unwrap_or("");
    let nums: Vec<usize> = header_str
        .split_whitespace()
        .filter_map(|t| t.parse::<usize>().ok())
        .collect();
    let mut out = Vec::with_capacity(n);
    for idx in 0..n {
        let (Some(&obj_num), Some(&off)) = (nums.get(idx * 2), nums.get(idx * 2 + 1)) else {
            break;
        };
        let abs = first + off;
        if abs >= decoded.len() {
            continue;
        }
        let mut parser = Parser::new(&decoded, abs);
        if let Some(val) = parser.parse_val()
            && let Ok(oid) = u32::try_from(obj_num)
        {
            out.push((oid, val));
        }
    }
    Ok(out)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(bytes: &'a [u8], pos: usize) -> Self {
        Self { bytes, pos }
    }

    fn skip_ws_and_comments(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() {
                self.pos += 1;
            } else if b == b'%' {
                while self.pos < self.bytes.len()
                    && self.bytes[self.pos] != b'\n'
                    && self.bytes[self.pos] != b'\r'
                {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn parse_val(&mut self) -> Option<PdfVal> {
        self.skip_ws_and_comments();
        let &b = self.bytes.get(self.pos)?;
        match b {
            b'/' => Some(PdfVal::Name(self.parse_name())),
            b'(' => Some(PdfVal::Str(self.parse_literal_str())),
            b'<' => {
                if self.bytes.get(self.pos + 1) == Some(&b'<') {
                    self.parse_dict()
                } else {
                    Some(PdfVal::HexStr(self.parse_hex_str()))
                }
            }
            b'[' => self.parse_array(),
            _ => self.parse_atom(),
        }
    }

    fn parse_name(&mut self) -> String {
        self.pos += 1; // skip '/'
        let mut out = Vec::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() || b"()<>[]{}/%".contains(&b) {
                break;
            }
            if b == b'#'
                && self.pos + 2 < self.bytes.len()
                && let Ok(hex_str) = std::str::from_utf8(&self.bytes[self.pos + 1..self.pos + 3])
                && let Ok(val) = u8::from_str_radix(hex_str, 16)
            {
                out.push(val);
                self.pos += 3;
                continue;
            }
            out.push(b);
            self.pos += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn parse_literal_str(&mut self) -> Vec<u8> {
        self.pos += 1; // skip '('
        let mut out = Vec::new();
        let mut depth = 1usize;
        while self.pos < self.bytes.len() && depth > 0 {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'(' => {
                    depth += 1;
                    out.push(b'(');
                }
                b')' => {
                    depth -= 1;
                    if depth > 0 {
                        out.push(b')');
                    }
                }
                b'\\' if self.pos < self.bytes.len() => {
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0C),
                        b'\r' => {
                            if self.bytes.get(self.pos) == Some(&b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut val = u32::from(esc - b'0');
                            for _ in 0..2 {
                                if let Some(&d @ b'0'..=b'7') = self.bytes.get(self.pos) {
                                    val = (val << 3) | u32::from(d - b'0');
                                    self.pos += 1;
                                } else {
                                    break;
                                }
                            }
                            out.push((val & 0xFF) as u8);
                        }
                        other => out.push(other),
                    }
                }
                other => out.push(other),
            }
        }
        out
    }

    fn parse_hex_str(&mut self) -> Vec<u8> {
        self.pos += 1; // skip '<'
        let mut nibbles = Vec::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'>' {
                break;
            }
            if let Some(n) = hex_val(b) {
                nibbles.push(n);
            }
        }
        if nibbles.len() % 2 == 1 {
            nibbles.push(0);
        }
        nibbles
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| (c[0] << 4) | c[1])
            .collect()
    }

    fn parse_array(&mut self) -> Option<PdfVal> {
        self.pos += 1; // skip '['
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments();
            if self.pos >= self.bytes.len() {
                break;
            }
            if self.bytes[self.pos] == b']' {
                self.pos += 1;
                break;
            }
            let item = self.parse_val()?;
            items.push(item);
        }
        Some(PdfVal::Array(items))
    }

    fn parse_dict(&mut self) -> Option<PdfVal> {
        self.pos += 2; // skip "<<"
        let mut map = BTreeMap::new();
        loop {
            self.skip_ws_and_comments();
            if self.pos + 1 < self.bytes.len()
                && self.bytes[self.pos] == b'>'
                && self.bytes[self.pos + 1] == b'>'
            {
                self.pos += 2;
                break;
            }
            if self.pos >= self.bytes.len() || self.bytes[self.pos] != b'/' {
                break;
            }
            let key = self.parse_name();
            let val = self.parse_val()?;
            map.insert(key, val);
        }
        Some(PdfVal::Dict(map))
    }

    fn parse_atom(&mut self) -> Option<PdfVal> {
        let tok = self.read_token()?;
        match tok {
            "true" => Some(PdfVal::Bool(true)),
            "false" => Some(PdfVal::Bool(false)),
            "null" => Some(PdfVal::Null),
            _ => {
                if let Ok(n) = tok.parse::<i64>() {
                    // Look ahead for indirect reference `N G R`.
                    let saved = self.pos;
                    self.skip_ws_and_comments();
                    if let Some(tok2) = self.read_token()
                        && let Ok(gen_num) = tok2.parse::<u16>()
                    {
                        self.skip_ws_and_comments();
                        if self.read_token() == Some("R")
                            && let Ok(obj_id) = u32::try_from(n)
                        {
                            return Some(PdfVal::Ref(obj_id, gen_num));
                        }
                    }
                    self.pos = saved;
                    Some(PdfVal::Int(n))
                } else if let Ok(r) = tok.parse::<f64>() {
                    Some(PdfVal::Real(r))
                } else {
                    None
                }
            }
        }
    }

    fn read_token(&mut self) -> Option<&'a str> {
        self.skip_ws_and_comments();
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() || b"()<>[]{}/%".contains(&b) {
                break;
            }
            self.pos += 1;
        }
        if self.pos == start {
            None
        } else {
            std::str::from_utf8(&self.bytes[start..self.pos]).ok()
        }
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
