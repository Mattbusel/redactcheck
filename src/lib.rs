//! redactcheck: machine-check PDF redactions.
//!
//! Finds text that is still present in the file under opaque boxes (the classic
//! "black rectangle drawn over text" failure), text under removable annotation
//! overlays (unapplied Redact marks, filled Square/Ink/Stamp annotations),
//! document metadata, prior revisions (incremental updates), embedded files and
//! JavaScript. In strict mode it also requires the file to carry no extractable
//! text at all (what a burned-in, image-only redaction must satisfy).

use lopdf::content::Content;
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::collections::HashMap;
mod std14;

type M = [f64; 6];
const ID: M = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn mul(a: &M, b: &M) -> M {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}
fn tp(m: &M, x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

#[derive(Clone, Copy, Debug)]
pub struct R {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}
impl R {
    fn from_pts(p: &[(f64, f64)]) -> R {
        let mut r = R { x0: f64::MAX, y0: f64::MAX, x1: f64::MIN, y1: f64::MIN };
        for &(x, y) in p {
            r.x0 = r.x0.min(x);
            r.y0 = r.y0.min(y);
            r.x1 = r.x1.max(x);
            r.y1 = r.y1.max(y);
        }
        r
    }
    fn box_of(m: &M, x0: f64, y0: f64, x1: f64, y1: f64) -> R {
        R::from_pts(&[tp(m, x0, y0), tp(m, x1, y0), tp(m, x0, y1), tp(m, x1, y1)])
    }
    fn area(&self) -> f64 {
        (self.x1 - self.x0).max(0.0) * (self.y1 - self.y0).max(0.0)
    }
    fn inter(&self, o: &R) -> f64 {
        let w = self.x1.min(o.x1) - self.x0.max(o.x0);
        let h = self.y1.min(o.y1) - self.y0.max(o.y0);
        if w <= 0.0 || h <= 0.0 {
            0.0
        } else {
            w * h
        }
    }
}

fn num(o: &Object) -> Option<f64> {
    match o {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(*r as f64),
        _ => None,
    }
}

fn deref<'a>(doc: &'a Document, o: &'a Object) -> &'a Object {
    let mut cur = o;
    for _ in 0..16 {
        match cur {
            Object::Reference(id) => match doc.get_object(*id) {
                Ok(n) => cur = n,
                Err(_) => return &Object::Null,
            },
            _ => return cur,
        }
    }
    cur
}
fn dget<'a>(doc: &'a Document, d: &'a Dictionary, k: &[u8]) -> Option<&'a Object> {
    d.get(k).ok().map(|o| deref(doc, o)).filter(|o| !matches!(o, Object::Null))
}
fn as_dict<'a>(o: &'a Object) -> Option<&'a Dictionary> {
    match o {
        Object::Dictionary(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}
fn stream_bytes(o: &Object) -> Option<Vec<u8>> {
    match o {
        Object::Stream(s) => s.decompressed_content().ok().or_else(|| Some(s.content.clone())),
        _ => None,
    }
}

// ---------------------------------------------------------------- fonts

#[derive(Clone)]
struct Font {
    two_byte: bool,
    widths: HashMap<u32, f64>, // in glyph-space units (already scaled to text space / fs)
    default_w: f64,
    tounicode: HashMap<u32, String>,
    simple_names: HashMap<u32, String>,
}

fn hexval(s: &str) -> Option<u32> {
    u32::from_str_radix(s, 16).ok()
}
fn utf16hex(s: &str) -> String {
    let b: Vec<u16> = (0..s.len() / 4)
        .filter_map(|i| u16::from_str_radix(&s[i * 4..i * 4 + 4], 16).ok())
        .collect();
    if s.len() == 2 {
        return hexval(s).and_then(char::from_u32).map(|c| c.to_string()).unwrap_or_default();
    }
    String::from_utf16_lossy(&b)
}

fn parse_cmap(data: &[u8], map: &mut HashMap<u32, String>) -> Option<usize> {
    let text = String::from_utf8_lossy(data);
    // tokenize: <hex>, [, ], words
    let mut toks: Vec<String> = Vec::new();
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if c == '<' {
            let mut h = String::new();
            for d in it.by_ref() {
                if d == '>' {
                    break;
                }
                if !d.is_whitespace() {
                    h.push(d);
                }
            }
            toks.push(format!("<{}", h));
        } else if c == '[' || c == ']' {
            toks.push(c.to_string());
        } else if c.is_whitespace() {
        } else {
            let mut w = c.to_string();
            while let Some(&d) = it.peek() {
                if d.is_whitespace() || d == '<' || d == '[' || d == ']' {
                    break;
                }
                w.push(d);
                it.next();
            }
            toks.push(w);
        }
    }
    let mut codelen = None;
    let mut i = 0;
    let mut mode = "";
    while i < toks.len() {
        let t = toks[i].as_str();
        match t {
            "begincodespacerange" => mode = "cs",
            "beginbfchar" => mode = "char",
            "beginbfrange" => mode = "range",
            "endcodespacerange" | "endbfchar" | "endbfrange" => mode = "",
            _ => {
                if mode == "cs" && t.starts_with('<') {
                    codelen.get_or_insert((t.len() - 1) / 2);
                    i += 1; // skip hi
                } else if mode == "char" && t.starts_with('<') && i + 1 < toks.len() {
                    if let Some(src) = hexval(&t[1..]) {
                        let dst = &toks[i + 1];
                        if let Some(stripped) = dst.strip_prefix('<') {
                            map.insert(src, utf16hex(stripped));
                        }
                    }
                    i += 1;
                } else if mode == "range" && t.starts_with('<') && i + 2 < toks.len() {
                    let lo = hexval(&t[1..]).unwrap_or(0);
                    let hi = hexval(&toks[i + 1][1..]).unwrap_or(0);
                    if toks[i + 2] == "[" {
                        let mut j = i + 3;
                        let mut c = lo;
                        while j < toks.len() && toks[j] != "]" {
                            if let Some(s) = toks[j].strip_prefix('<') {
                                map.insert(c, utf16hex(s));
                            }
                            c += 1;
                            j += 1;
                        }
                        i = j;
                    } else if let Some(s) = toks[i + 2].strip_prefix('<') {
                        let base: Vec<u16> = (0..s.len() / 4)
                            .filter_map(|k| u16::from_str_radix(&s[k * 4..k * 4 + 4], 16).ok())
                            .collect();
                        if hi >= lo && hi - lo < 65536 {
                            for c in lo..=hi {
                                let mut b = base.clone();
                                if let Some(last) = b.last_mut() {
                                    *last = last.wrapping_add((c - lo) as u16);
                                }
                                map.insert(c, String::from_utf16_lossy(&b));
                            }
                        }
                        i += 2;
                    }
                }
            }
        }
        i += 1;
    }
    codelen
}

fn glyph_name_to_str(n: &str) -> Option<String> {
    if n.chars().count() == 1 {
        return Some(n.to_string());
    }
    if let Some(h) = n.strip_prefix("uni") {
        if h.len() >= 4 {
            return hexval(&h[..4]).and_then(char::from_u32).map(|c| c.to_string());
        }
    }
    let s = match n {
        "space" => " ",
        "period" => ".",
        "comma" => ",",
        "hyphen" => "-",
        "colon" => ":",
        "semicolon" => ";",
        "zero" => "0",
        "one" => "1",
        "two" => "2",
        "three" => "3",
        "four" => "4",
        "five" => "5",
        "six" => "6",
        "seven" => "7",
        "eight" => "8",
        "nine" => "9",
        "parenleft" => "(",
        "parenright" => ")",
        "slash" => "/",
        "at" => "@",
        "ampersand" => "&",
        "quoteright" => "'",
        "quotesingle" => "'",
        "dollar" => "$",
        _ => return None,
    };
    Some(s.to_string())
}

fn load_font(doc: &Document, fd: &Dictionary) -> Font {
    let subtype = dget(doc, fd, b"Subtype").and_then(|o| o.as_name().ok()).unwrap_or(b"");
    let mut f = Font {
        two_byte: false,
        widths: HashMap::new(),
        default_w: 0.5,
        tounicode: HashMap::new(),
        simple_names: HashMap::new(),
    };
    let mut cl = None;
    if let Some(tu) = dget(doc, fd, b"ToUnicode") {
        if let Some(b) = stream_bytes(tu) {
            cl = parse_cmap(&b, &mut f.tounicode);
        }
    }
    if subtype == b"Type0" {
        f.two_byte = cl.map(|c| c >= 2).unwrap_or(true);
        f.default_w = 1.0;
        if let Some(Object::Array(ds)) = dget(doc, fd, b"DescendantFonts") {
            if let Some(cid) = ds.first().map(|o| deref(doc, o)).and_then(as_dict) {
                if let Some(dw) = dget(doc, cid, b"DW").and_then(num) {
                    f.default_w = dw / 1000.0;
                }
                if let Some(Object::Array(w)) = dget(doc, cid, b"W") {
                    let mut i = 0;
                    while i < w.len() {
                        let c0 = num(deref(doc, &w[i])).unwrap_or(0.0) as u32;
                        if i + 1 < w.len() {
                            if let Object::Array(ws) = deref(doc, &w[i + 1]) {
                                for (k, wv) in ws.iter().enumerate() {
                                    if let Some(v) = num(deref(doc, wv)) {
                                        f.widths.insert(c0 + k as u32, v / 1000.0);
                                    }
                                }
                                i += 2;
                                continue;
                            }
                        }
                        if i + 2 < w.len() {
                            let c1 = num(deref(doc, &w[i + 1])).unwrap_or(0.0) as u32;
                            let v = num(deref(doc, &w[i + 2])).unwrap_or(1000.0) / 1000.0;
                            if c1 >= c0 && c1 - c0 < 65536 {
                                for c in c0..=c1 {
                                    f.widths.insert(c, v);
                                }
                            }
                        }
                        i += 3;
                    }
                }
            }
        }
        return f;
    }
    let scale = if subtype == b"Type3" {
        match dget(doc, fd, b"FontMatrix") {
            Some(Object::Array(a)) if !a.is_empty() => num(&a[0]).unwrap_or(0.001),
            _ => 0.001,
        }
    } else {
        0.001
    };
    let base = dget(doc, fd, b"BaseFont").and_then(|o| o.as_name().ok()).unwrap_or(b"");
    let bs = String::from_utf8_lossy(base).to_lowercase();
    f.default_w = if bs.contains("courier") { 0.6 } else if bs.contains("times") { 0.5 } else { 0.556 };
    if let Some(desc) = dget(doc, fd, b"FontDescriptor").and_then(as_dict) {
        if let Some(mw) = dget(doc, desc, b"MissingWidth").and_then(num) {
            if mw > 0.0 {
                f.default_w = mw * scale;
            }
        }
    }
    if scale == 0.001 && dget(doc, fd, b"Widths").is_none() {
        if let Some(t) = std14::std14(&String::from_utf8_lossy(base)) {
            for (k, w) in t.iter().enumerate() {
                f.widths.insert(32 + k as u32, *w as f64 / 1000.0);
            }
        } else if bs.contains("courier") {
            f.default_w = 0.6;
        }
    }
    let first = dget(doc, fd, b"FirstChar").and_then(num).unwrap_or(0.0) as u32;
    if let Some(Object::Array(ws)) = dget(doc, fd, b"Widths") {
        for (k, w) in ws.iter().enumerate() {
            if let Some(v) = num(deref(doc, w)) {
                f.widths.insert(first + k as u32, v * scale);
            }
        }
    }
    if let Some(enc) = dget(doc, fd, b"Encoding").and_then(as_dict) {
        if let Some(Object::Array(diff)) = dget(doc, enc, b"Differences") {
            let mut code = 0u32;
            for o in diff {
                match deref(doc, o) {
                    Object::Integer(i) => code = *i as u32,
                    Object::Name(n) => {
                        if let Some(s) = glyph_name_to_str(&String::from_utf8_lossy(n)) {
                            f.simple_names.insert(code, s);
                        }
                        code += 1;
                    }
                    _ => {}
                }
            }
        }
    }
    f
}

impl Font {
    fn decode(&self, code: u32) -> String {
        if let Some(s) = self.tounicode.get(&code) {
            return s.clone();
        }
        if let Some(s) = self.simple_names.get(&code) {
            return s.clone();
        }
        if self.two_byte {
            return "\u{FFFD}".into();
        }
        match code {
            0x92 => "'".into(),
            0x93 | 0x94 => "\"".into(),
            0x96 | 0x97 => "-".into(),
            c => char::from_u32(c).map(|c| c.to_string()).unwrap_or_default(),
        }
    }
    fn width(&self, code: u32) -> f64 {
        *self.widths.get(&code).unwrap_or(&self.default_w)
    }
}

// ---------------------------------------------------------------- interpreter

#[derive(Clone, Debug)]
pub struct Glyph {
    pub seq: usize,
    pub r: R,
    pub ch: String,
    pub invisible: bool,
    pub lum: Option<f64>,
}
#[derive(Clone, Debug)]
pub struct Cover {
    pub seq: usize,
    pub r: R,
    pub dark: bool,
    pub lum: f64,
    pub kind: &'static str, // "box" | "image"
}

#[derive(Clone)]
struct GState {
    ctm: M,
    fill: Option<f64>, // luminance of nonstroking color if a solid colour
    alpha: f64,
    font: Option<std::rc::Rc<Font>>,
    fs: f64,
    tc: f64,
    tw: f64,
    th: f64,
    tl: f64,
    rise: f64,
    tr: i64,
    clip: Option<R>,
}

pub struct PageScan {
    pub glyphs: Vec<Glyph>,
    pub covers: Vec<Cover>,
    pub errors: Vec<String>,
}

struct Interp<'a> {
    doc: &'a Document,
    seq: usize,
    out: PageScan,
    fonts: HashMap<ObjectId, std::rc::Rc<Font>>,
    depth: usize,
}

fn lum3(r: f64, g: f64, b: f64) -> f64 {
    0.299 * r + 0.587 * g + 0.114 * b
}

impl<'a> Interp<'a> {
    fn font_for(&mut self, res: Option<&Dictionary>, name: &[u8]) -> Option<std::rc::Rc<Font>> {
        let doc = self.doc;
        let fonts = res.and_then(|r| dget(doc, r, b"Font")).and_then(as_dict)?;
        let raw = fonts.get(name).ok()?;
        if let Object::Reference(id) = raw {
            if let Some(f) = self.fonts.get(id) {
                return Some(f.clone());
            }
            let fd = as_dict(deref(doc, raw))?;
            let f = std::rc::Rc::new(load_font(doc, fd));
            self.fonts.insert(*id, f.clone());
            return Some(f);
        }
        Some(std::rc::Rc::new(load_font(doc, as_dict(raw)?)))
    }

    fn run(&mut self, content: &[u8], res: Option<&Dictionary>, gs0: GState) {
        if self.depth > 8 {
            return;
        }
        let ops = match Content::decode(content) {
            Ok(c) => c.operations,
            Err(e) => {
                self.out.errors.push(format!("content parse: {:?}", e));
                return;
            }
        };
        let doc = self.doc;
        let mut gs = gs0;
        let mut stack: Vec<GState> = Vec::new();
        let mut subs: Vec<(Vec<(f64, f64)>, bool)> = Vec::new(); // subpaths + axis-aligned flag
        let mut rects: Vec<R> = Vec::new();
        let mut pending_clip = false;
        let mut tm = ID;
        let mut tlm = ID;
        for op in ops {
            let a = &op.operands;
            let n = |i: usize| a.get(i).and_then(num).unwrap_or(0.0);
            match op.operator.as_str() {
                "q" => stack.push(gs.clone()),
                "Q" => {
                    if let Some(s) = stack.pop() {
                        gs = s
                    }
                }
                "cm" => gs.ctm = mul(&[n(0), n(1), n(2), n(3), n(4), n(5)], &gs.ctm),
                "g" => gs.fill = Some(n(0)),
                "rg" => gs.fill = Some(lum3(n(0), n(1), n(2))),
                "k" => {
                    let (c, m_, y, k) = (n(0), n(1), n(2), n(3));
                    gs.fill = Some(lum3((1.0 - c) * (1.0 - k), (1.0 - m_) * (1.0 - k), (1.0 - y) * (1.0 - k)));
                }
                "cs" => gs.fill = Some(0.0),
                "sc" | "scn" => {
                    let nums: Vec<f64> = a.iter().filter_map(num).collect();
                    let has_name = a.iter().any(|o| matches!(o, Object::Name(_)));
                    gs.fill = if has_name {
                        None
                    } else {
                        match nums.len() {
                            1 => Some(nums[0]),
                            3 => Some(lum3(nums[0], nums[1], nums[2])),
                            4 => Some(lum3(
                                (1.0 - nums[0]) * (1.0 - nums[3]),
                                (1.0 - nums[1]) * (1.0 - nums[3]),
                                (1.0 - nums[2]) * (1.0 - nums[3]),
                            )),
                            _ => None,
                        }
                    };
                }
                "gs" => {
                    if let Some(Object::Name(nm)) = a.first() {
                        if let Some(eg) = res
                            .and_then(|r| dget(doc, r, b"ExtGState"))
                            .and_then(as_dict)
                            .and_then(|d| dget(doc, d, nm))
                            .and_then(as_dict)
                        {
                            if let Some(ca) = dget(doc, eg, b"ca").and_then(num) {
                                gs.alpha = ca;
                            }
                        }
                    }
                }
                "re" => {
                    let (x, y, w, h) = (n(0), n(1), n(2), n(3));
                    rects.push(R::box_of(&gs.ctm, x, y, x + w, y + h));
                }
                "m" => {
                    subs.push((vec![tp(&gs.ctm, n(0), n(1))], true));
                }
                "l" => {
                    let p = tp(&gs.ctm, n(0), n(1));
                    if let Some(sp) = subs.last_mut() {
                        if let Some(&q) = sp.0.last() {
                            if (p.0 - q.0).abs() > 0.5 && (p.1 - q.1).abs() > 0.5 {
                                sp.1 = false;
                            }
                        }
                        sp.0.push(p);
                    }
                }
                "c" | "v" | "y" => {
                    if let Some(sp) = subs.last_mut() {
                        sp.1 = false;
                    }
                }
                "h" => {}
                "W" | "W*" => pending_clip = true,
                "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "n" | "S" | "s" => {
                    let fills = !matches!(op.operator.as_str(), "n" | "S" | "s");
                    if pending_clip {
                        let mut pts: Vec<(f64, f64)> = subs.iter().flat_map(|s| s.0.iter().cloned()).collect();
                        for r in &rects {
                            pts.push((r.x0, r.y0));
                            pts.push((r.x1, r.y1));
                        }
                        if !pts.is_empty() {
                            let b = R::from_pts(&pts);
                            gs.clip = Some(match gs.clip {
                                Some(c) => R { x0: c.x0.max(b.x0), y0: c.y0.max(b.y0), x1: c.x1.min(b.x1), y1: c.y1.min(b.y1) },
                                None => b,
                            });
                        }
                        pending_clip = false;
                    }
                    if fills {
                        let mut shapes = rects.clone();
                        let mut curved = false;
                        for (pts, ok) in &subs {
                            if pts.len() >= 4 && *ok {
                                shapes.push(R::from_pts(pts));
                            } else if pts.len() >= 3 {
                                curved = true;
                            }
                        }
                        // a fill with nested subpaths is a ring/border (inner path is a hole): not a cover
                        let nested = shapes.iter().enumerate().any(|(i, a)| {
                            shapes.iter().enumerate().any(|(j, b)| i != j && a.x0 <= b.x0 + 0.5 && a.y0 <= b.y0 + 0.5 && a.x1 >= b.x1 - 0.5 && a.y1 >= b.y1 - 0.5)
                        });
                        if nested || curved {
                            shapes.clear();
                        }
                        if let Some(l) = gs.fill {
                            if gs.alpha > 0.9 {
                                for mut r in shapes {
                                    if let Some(c) = gs.clip {
                                        r = R { x0: r.x0.max(c.x0), y0: r.y0.max(c.y0), x1: r.x1.min(c.x1), y1: r.y1.min(c.y1) };
                                    }
                                    if r.area() > 4.0 {
                                        self.seq += 1;
                                        self.out.covers.push(Cover { seq: self.seq, r, dark: l <= 0.25, lum: l, kind: "box" });
                                    }
                                }
                            }
                        }
                    }
                    rects.clear();
                    subs.clear();
                }
                "BT" => {
                    tm = ID;
                    tlm = ID;
                }
                "Tf" => {
                    if let Some(Object::Name(nm)) = a.first() {
                        gs.font = self.font_for(res, nm);
                    }
                    gs.fs = n(1);
                }
                "Tc" => gs.tc = n(0),
                "Tw" => gs.tw = n(0),
                "Tz" => gs.th = n(0) / 100.0,
                "TL" => gs.tl = n(0),
                "Ts" => gs.rise = n(0),
                "Tr" => gs.tr = n(0) as i64,
                "Tm" => {
                    tm = [n(0), n(1), n(2), n(3), n(4), n(5)];
                    tlm = tm;
                }
                "Td" | "TD" => {
                    if op.operator == "TD" {
                        gs.tl = -n(1);
                    }
                    tlm = mul(&[1.0, 0.0, 0.0, 1.0, n(0), n(1)], &tlm);
                    tm = tlm;
                }
                "T*" => {
                    tlm = mul(&[1.0, 0.0, 0.0, 1.0, 0.0, -gs.tl], &tlm);
                    tm = tlm;
                }
                "Tj" | "'" | "\"" | "TJ" => {
                    if op.operator == "'" || op.operator == "\"" {
                        if op.operator == "\"" {
                            gs.tw = n(0);
                            gs.tc = n(1);
                        }
                        tlm = mul(&[1.0, 0.0, 0.0, 1.0, 0.0, -gs.tl], &tlm);
                        tm = tlm;
                    }
                    let items: Vec<Object> = if op.operator == "TJ" {
                        match a.first() {
                            Some(Object::Array(v)) => v.clone(),
                            _ => vec![],
                        }
                    } else {
                        a.last().cloned().into_iter().collect()
                    };
                    for it in items {
                        match it {
                            Object::String(bytes, _) => self.show(&bytes, &mut gs, &mut tm),
                            o => {
                                if let Some(v) = num(&o) {
                                    let tx = -v / 1000.0 * gs.fs * gs.th;
                                    tm = mul(&[1.0, 0.0, 0.0, 1.0, tx, 0.0], &tm);
                                }
                            }
                        }
                    }
                }
                "Do" => {
                    if let Some(Object::Name(nm)) = a.first() {
                        let xo = res.and_then(|r| dget(doc, r, b"XObject")).and_then(as_dict).and_then(|d| dget(doc, d, nm));
                        if let Some(Object::Stream(s)) = xo {
                            let st = s.dict.get(b"Subtype").ok().and_then(|o| o.as_name().ok()).unwrap_or(b"");
                            if st == b"Image" {
                                let mut r = R::box_of(&gs.ctm, 0.0, 0.0, 1.0, 1.0);
                                if let Some(c) = gs.clip {
                                    r = R { x0: r.x0.max(c.x0), y0: r.y0.max(c.y0), x1: r.x1.min(c.x1), y1: r.y1.min(c.y1) };
                                }
                                self.seq += 1;
                                self.out.covers.push(Cover { seq: self.seq, r, dark: false, lum: -1.0, kind: "image" });
                            } else if st == b"Form" {
                                let mut g2 = gs.clone();
                                if let Some(Object::Array(mx)) = dget(doc, &s.dict, b"Matrix") {
                                    if mx.len() == 6 {
                                        let m: Vec<f64> = mx.iter().map(|o| num(o).unwrap_or(0.0)).collect();
                                        g2.ctm = mul(&[m[0], m[1], m[2], m[3], m[4], m[5]], &gs.ctm);
                                    }
                                }
                                let r2 = dget(doc, &s.dict, b"Resources").and_then(as_dict).or(res);
                                if let Ok(bytes) = s.decompressed_content().or_else(|_| Ok::<_, ()>(s.content.clone())) {
                                    self.depth += 1;
                                    self.run(&bytes, r2, g2);
                                    self.depth -= 1;
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn show(&mut self, bytes: &[u8], gs: &mut GState, tm: &mut M) {
        let font = match &gs.font {
            Some(f) => f.clone(),
            None => return,
        };
        let step = if font.two_byte { 2 } else { 1 };
        let mut i = 0;
        while i + step <= bytes.len() {
            let code = if step == 2 { ((bytes[i] as u32) << 8) | bytes[i + 1] as u32 } else { bytes[i] as u32 };
            i += step;
            let w0 = font.width(code);
            let ch = font.decode(code);
            let trm = mul(tm, &gs.ctm);
            let gw = w0 * gs.fs * gs.th;
            let r = R::box_of(&trm, 0.0, gs.rise - 0.2 * gs.fs, gw, gs.rise + 0.75 * gs.fs);
            self.seq += 1;
            self.out.glyphs.push(Glyph { seq: self.seq, r, ch: ch.clone(), invisible: gs.tr == 3 || gs.tr == 7, lum: gs.fill });
            let space = if step == 1 && code == 32 { gs.tw } else { 0.0 };
            let tx = (w0 * gs.fs + gs.tc + space) * gs.th;
            *tm = mul(&[1.0, 0.0, 0.0, 1.0, tx, 0.0], tm);
        }
    }
}

fn page_attr<'a>(doc: &'a Document, page: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
    let mut cur = page;
    for _ in 0..32 {
        if let Some(v) = dget(doc, cur, key) {
            return Some(v);
        }
        cur = dget(doc, cur, b"Parent").and_then(as_dict)?;
    }
    None
}

pub fn scan_page(doc: &Document, pid: ObjectId) -> (PageScan, R) {
    let mut ip = Interp { doc, seq: 0, out: PageScan { glyphs: vec![], covers: vec![], errors: vec![] }, fonts: HashMap::new(), depth: 0 };
    let page = doc.get_object(pid).ok().and_then(as_dict);
    let mut mb = R { x0: 0.0, y0: 0.0, x1: 612.0, y1: 792.0 };
    if let Some(page) = page {
        if let Some(Object::Array(a)) = page_attr(doc, page, b"MediaBox") {
            if a.len() == 4 {
                let v: Vec<f64> = a.iter().map(|o| num(deref(doc, o)).unwrap_or(0.0)).collect();
                mb = R { x0: v[0].min(v[2]), y0: v[1].min(v[3]), x1: v[0].max(v[2]), y1: v[1].max(v[3]) };
            }
        }
        let res = page_attr(doc, page, b"Resources").and_then(as_dict);
        let content = doc.get_page_content(pid);
        let gs = GState { ctm: ID, fill: Some(0.0), alpha: 1.0, font: None, fs: 0.0, tc: 0.0, tw: 0.0, th: 1.0, tl: 0.0, rise: 0.0, tr: 0, clip: None };
        ip.run(&content, res, gs);
    }
    (ip.out, mb)
}

// ---------------------------------------------------------------- report

#[derive(Debug, Clone)]
pub struct Leak {
    pub page: u32,
    pub kind: String,
    pub text: String,
    pub rect: R,
}

#[derive(Debug, Default)]
pub struct Report {
    pub pages: u32,
    pub text_glyphs: usize,
    pub leaks: Vec<Leak>,
    pub info: Vec<(String, String)>,
    pub xmp: bool,
    pub revisions: usize,
    pub embedded_files: usize,
    pub javascript: bool,
    pub annotations: usize,
    pub form_fields: usize,
    pub errors: Vec<String>,
    pub encrypted: bool,
}

const COVER_FRAC: f64 = 0.7;

/// Redaction overlay labels that tools print inside the box on purpose (not leaks).
fn is_label(t: &str) -> bool {
    let n: String = t.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
    const L: &[&str] = &["redacted", "redaction", "privilege", "privileged", "withheld", "confidential", "pii", "sealed", "exempt", "exemption", "attorneyclientprivilege", "workproduct", "acp", "awp", "nonresponsive", "nr"];
    if L.contains(&n.as_str()) || (n.len() >= 5 && L.iter().any(|l| l.starts_with(n.as_str()))) {
        return true;
    }
    // FOIA exemption codes: (b)(6), b6, (b)(7)(C), ex6, exemption 5
    let t2 = t.to_lowercase().replace(' ', "");
    let mut rest = t2.trim_start_matches("exemption").trim_start_matches("ex.").trim_start_matches("ex").to_string();
    rest.retain(|c| c != '(' && c != ')' && c != ',' && c != ';' && c != '.');
    !rest.is_empty() && rest.len() <= 12 && rest.chars().all(|c| c.is_ascii_digit() || matches!(c, 'b' | 'a' | 'c' | 'd' | 'e' | 'f'))
        && rest.chars().any(|c| c.is_ascii_digit())
}

fn group_leaks(page: u32, kind: &str, glyphs: &[(usize, &Glyph)], cover_r: &dyn Fn(usize) -> R, out: &mut Vec<Leak>) {
    // glyphs: (cover index, glyph) in content order
    let mut cur: Option<(usize, String, R)> = None;
    let flush = |c: Option<(usize, String, R)>, out: &mut Vec<Leak>| {
        if let Some((ci, s, _)) = c {
            let t = s.trim().to_string();
            if t.chars().any(|ch| ch.is_alphanumeric()) && !is_label(&t) {
                out.push(Leak { page, kind: kind.to_string(), text: t, rect: cover_r(ci) });
            }
        }
    };
    for (ci, g) in glyphs {
        match &mut cur {
            Some((c, s, _)) if *c == *ci => s.push_str(&g.ch),
            _ => {
                flush(cur.take(), out);
                cur = Some((*ci, g.ch.clone(), g.r));
            }
        }
    }
    flush(cur, out);
}

pub fn analyze(bytes: &[u8]) -> Report {
    let mut rep = Report::default();
    // count revisions from raw bytes (each incremental update appends %%EOF)
    let mut eofs = 0;
    let mut i = 0;
    while let Some(p) = bytes[i..].windows(5).position(|w| w == b"%%EOF") {
        eofs += 1;
        i += p + 5;
    }
    let linearized = bytes.len() > 1024 && bytes[..1024].windows(11).any(|w| w == b"/Linearized");
    rep.revisions = if linearized && eofs > 1 { eofs - 1 } else { eofs.max(1) };

    let doc = match Document::load_mem(bytes) {
        Ok(d) => d,
        Err(e) => {
            rep.errors.push(format!("cannot parse PDF: {:?}", e));
            return rep;
        }
    };
    rep.encrypted = doc.trailer.get(b"Encrypt").is_ok();
    if let Some(info) = dget(&doc, &doc.trailer, b"Info").and_then(as_dict) {
        for (k, v) in info.iter() {
            if let Object::String(s, _) = deref(&doc, v) {
                let txt = if s.starts_with(&[0xFE, 0xFF]) {
                    let u: Vec<u16> = s[2..].chunks(2).filter(|c| c.len() == 2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                    String::from_utf16_lossy(&u)
                } else {
                    s.iter().map(|&b| b as char).collect()
                };
                if !txt.trim().is_empty() {
                    rep.info.push((String::from_utf8_lossy(k).to_string(), txt));
                }
            }
        }
    }
    if let Some(cat) = dget(&doc, &doc.trailer, b"Root").and_then(as_dict) {
        rep.xmp = dget(&doc, cat, b"Metadata").is_some();
        if let Some(names) = dget(&doc, cat, b"Names").and_then(as_dict) {
            if let Some(ef) = dget(&doc, names, b"EmbeddedFiles").and_then(as_dict) {
                if let Some(Object::Array(a)) = dget(&doc, ef, b"Names") {
                    rep.embedded_files = a.len() / 2;
                } else {
                    rep.embedded_files = 1;
                }
            }
            rep.javascript |= dget(&doc, names, b"JavaScript").is_some();
        }
        if let Some(oa) = dget(&doc, cat, b"OpenAction").and_then(as_dict) {
            rep.javascript |= dget(&doc, oa, b"JS").is_some();
        }
        if let Some(af) = dget(&doc, cat, b"AcroForm").and_then(as_dict) {
            if let Some(Object::Array(f)) = dget(&doc, af, b"Fields") {
                rep.form_fields = f.len();
            }
        }
    }
    let pages = doc.get_pages();
    rep.pages = pages.len() as u32;
    for (&pno, &pid) in pages.iter() {
        let (scan, mb) = scan_page(&doc, pid);
        for e in scan.errors.iter().take(3) {
            rep.errors.push(format!("page {}: {}", pno, e));
        }
        let page_area = mb.area().max(1.0);
        rep.text_glyphs += scan.glyphs.iter().filter(|g| !g.ch.trim().is_empty()).count();
        // 1) text under opaque boxes / images painted later
        let mut hits_dark: Vec<(usize, &Glyph)> = Vec::new();
        let mut hits_other: Vec<(usize, &Glyph)> = Vec::new();
        let mut hits_img: Vec<(usize, &Glyph)> = Vec::new();
        for g in &scan.glyphs {
            let ga = g.r.area();
            if ga <= 0.0 {
                continue;
            }
            let mut above: Option<usize> = None;
            let mut below: Option<usize> = None;
            for (ci, c) in scan.covers.iter().enumerate() {
                if c.r.inter(&g.r) / ga < COVER_FRAC {
                    continue;
                }
                let frac = c.r.area() / page_area;
                if c.seq > g.seq {
                    let ok = match c.kind {
                        "image" => frac < 0.25,
                        _ => c.dark || frac < 0.3,
                    };
                    if ok && above.map(|p| !scan.covers[p].dark && c.dark).unwrap_or(true) {
                        above = Some(ci);
                    }
                } else if below.map(|p| scan.covers[p].seq < c.seq).unwrap_or(true) {
                    below = Some(ci);
                }
            }
            if let Some(ci) = above {
                let c = &scan.covers[ci];
                if c.kind == "image" {
                    hits_img.push((ci, g));
                } else if c.dark {
                    hits_dark.push((ci, g));
                } else {
                    hits_other.push((ci, g));
                }
            } else if let Some(ci) = below {
                // glyph painted on top: hidden only if the surface right under it is a dark box
                // and the glyph is invisible or the same colour as that box
                let c = &scan.covers[ci];
                if c.kind == "box" && c.dark && (g.invisible || g.lum.map(|l| (l - c.lum).abs() < 0.05).unwrap_or(false)) {
                    hits_dark.push((ci, g));
                }
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if std::env::var("RC_DEBUG").is_ok() {
            for c in scan.covers.iter().filter(|c| c.dark) {
                let near: String = scan.glyphs.iter().filter(|g| c.r.inter(&g.r) > 0.0).map(|g| format!("{}@{}:{:.0},{:.0},{:.0},{:.0} ", g.ch, g.seq, g.r.x0, g.r.y0, g.r.x1, g.r.y1)).take(4).collect();
                eprintln!("cover seq {} {:?} near: {}", c.seq, c.r, near);
            }
        }
        let cr = |ci: usize| scan.covers[ci].r;
        group_leaks(pno, "text_under_black_box", &hits_dark, &cr, &mut rep.leaks);
        group_leaks(pno, "text_under_opaque_shape", &hits_other, &cr, &mut rep.leaks);
        group_leaks(pno, "text_under_image", &hits_img, &cr, &mut rep.leaks);
        // 2) annotations that only overlay text (removable)
        if let Some(page) = doc.get_object(pid).ok().and_then(as_dict) {
            if let Some(Object::Array(annots)) = dget(&doc, page, b"Annots") {
                rep.annotations += annots.len();
                let mut ann_rects: Vec<(R, String)> = Vec::new();
                for a in annots {
                    if let Some(ad) = as_dict(deref(&doc, a)) {
                        let st = String::from_utf8_lossy(dget(&doc, ad, b"Subtype").and_then(|o| o.as_name().ok()).unwrap_or(b"")).to_string();
                        let color_key: &[u8] = if st == "Highlight" { b"C" } else { b"IC" };
                        let dark = match dget(&doc, ad, color_key) {
                            Some(Object::Array(c)) => {
                                let v: Vec<f64> = c.iter().filter_map(num).collect();
                                match v.len() {
                                    1 => v[0] <= 0.25,
                                    3 => lum3(v[0], v[1], v[2]) <= 0.25,
                                    4 => v[3] >= 0.75,
                                    _ => false,
                                }
                            }
                            _ => false,
                        };
                        let keep = st == "Redact" || (dark && matches!(st.as_str(), "Square" | "Polygon" | "Circle" | "Highlight"));
                        if !keep {
                            continue;
                        }
                        if let Some(Object::Array(r)) = dget(&doc, ad, b"Rect") {
                            if r.len() == 4 {
                                let v: Vec<f64> = r.iter().map(|o| num(deref(&doc, o)).unwrap_or(0.0)).collect();
                                ann_rects.push((R { x0: v[0].min(v[2]), y0: v[1].min(v[3]), x1: v[0].max(v[2]), y1: v[1].max(v[3]) }, st));
                            }
                        }
                    }
                }
                for (ar, st) in &ann_rects {
                    let hits: Vec<(usize, &Glyph)> = scan.glyphs.iter().filter(|g| g.r.area() > 0.0 && ar.inter(&g.r) / g.r.area() >= COVER_FRAC).map(|g| (0usize, g)).collect();
                    let kind = if st == "Redact" { "unapplied_redact_annotation".to_string() } else { format!("text_under_{}_annotation", st.to_lowercase()) };
                    let rr = *ar;
                    group_leaks(pno, &kind, &hits, &move |_| rr, &mut rep.leaks);
                }
            }
        }
    }
    rep
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

impl Report {
    /// leak verdict: FAIL if any covered text survives; strict adds "burned-in" requirements.
    pub fn verdict(&self, strict: bool) -> (&'static str, Vec<String>) {
        let mut why = Vec::new();
        if !self.errors.is_empty() && self.pages == 0 {
            return ("ERROR", self.errors.clone());
        }
        let real = self.leaks.iter().filter(|l| l.kind != "text_under_image").count();
        if real > 0 {
            why.push(format!("{} covered text span(s) still extractable", real));
        }
        if strict {
            if self.text_glyphs > 0 {
                why.push(format!("{} extractable text glyphs remain", self.text_glyphs));
            }
            if !self.info.is_empty() {
                why.push("document info metadata present".into());
            }
            if self.xmp {
                why.push("XMP metadata present".into());
            }
            if self.revisions > 1 {
                why.push(format!("{} revisions (incremental updates) present", self.revisions));
            }
            if self.annotations > 0 {
                why.push(format!("{} annotations present", self.annotations));
            }
            if self.embedded_files > 0 {
                why.push("embedded files present".into());
            }
            if self.javascript {
                why.push("JavaScript present".into());
            }
            if self.form_fields > 0 {
                why.push("form fields present".into());
            }
        }
        if why.is_empty() {
            ("PASS", why)
        } else {
            ("FAIL", why)
        }
    }

    pub fn to_json(&self, strict: bool) -> String {
        let (v, why) = self.verdict(strict);
        let mut s = String::new();
        s.push_str(&format!("{{\"verdict\":\"{}\",\"strict\":{},\"reasons\":[{}],", v, strict, why.iter().map(|w| format!("\"{}\"", esc(w))).collect::<Vec<_>>().join(",")));
        s.push_str(&format!("\"pages\":{},\"text_glyphs\":{},\"revisions\":{},\"xmp\":{},\"embedded_files\":{},\"javascript\":{},\"annotations\":{},\"form_fields\":{},\"encrypted\":{},", self.pages, self.text_glyphs, self.revisions, self.xmp, self.embedded_files, self.javascript, self.annotations, self.form_fields, self.encrypted));
        s.push_str("\"info\":{");
        s.push_str(&self.info.iter().map(|(k, v)| format!("\"{}\":\"{}\"", esc(k), esc(v))).collect::<Vec<_>>().join(","));
        s.push_str("},\"leaks\":[");
        s.push_str(
            &self
                .leaks
                .iter()
                .map(|l| format!("{{\"page\":{},\"kind\":\"{}\",\"text\":\"{}\",\"rect\":[{:.1},{:.1},{:.1},{:.1}]}}", l.page, l.kind, esc(&l.text), l.rect.x0, l.rect.y0, l.rect.x1, l.rect.y1))
                .collect::<Vec<_>>()
                .join(","),
        );
        s.push_str("],\"errors\":[");
        s.push_str(&self.errors.iter().take(10).map(|e| format!("\"{}\"", esc(e))).collect::<Vec<_>>().join(","));
        s.push_str("]}");
        s
    }
}

// ---------------------------------------------------------------- wasm ABI
#[cfg(target_arch = "wasm32")]
unsafe fn wasm_set_out(j: String) -> *const u8 {
    wasm::set_out(j)
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    static mut OUT: Vec<u8> = Vec::new();
    #[no_mangle]
    pub extern "C" fn rc_alloc(n: usize) -> *mut u8 {
        let mut v = Vec::<u8>::with_capacity(n);
        let p = v.as_mut_ptr();
        std::mem::forget(v);
        p
    }
    #[no_mangle]
    pub unsafe extern "C" fn rc_free(p: *mut u8, n: usize) {
        drop(Vec::from_raw_parts(p, 0, n));
    }
    /// Analyse `len` bytes at `p`; returns pointer to JSON (length via rc_out_len).
    #[no_mangle]
    pub unsafe extern "C" fn rc_check(p: *const u8, len: usize, strict: u32) -> *const u8 {
        let bytes = std::slice::from_raw_parts(p, len);
        super::wasm_set_out(super::analyze(bytes).to_json(strict != 0))
    }
    pub unsafe fn set_out(j: String) -> *const u8 {
        OUT = j.into_bytes();
        #[allow(static_mut_refs)]
        OUT.as_ptr()
    }
    #[no_mangle]
    pub unsafe extern "C" fn rc_out_len() -> usize {
        #[allow(static_mut_refs)]
        OUT.len()
    }
}

/// Per-page text with an exact box per character (PDF user space), for PII search + box placement.
/// JSON: {"pages":[{"t":"text","b":[[x0,y0,x1,y1] | 0, ...]}]} where b has one entry per char of t
/// (0 = synthetic separator with no box).
pub fn glyph_json(bytes: &[u8]) -> String {
    let doc = match Document::load_mem(bytes) {
        Ok(d) => d,
        Err(_) => return "{\"pages\":null}".into(),
    };
    let mut out = String::from("{\"pages\":[");
    for (k, (_, &pid)) in doc.get_pages().iter().enumerate() {
        let (scan, _) = scan_page(&doc, pid);
        let mut t = String::new();
        let mut b: Vec<String> = Vec::new();
        let mut prev: Option<&Glyph> = None;
        for g in &scan.glyphs {
            if g.r.area() <= 0.0 {
                continue;
            }
            if let Some(p) = prev {
                let h = (p.r.y1 - p.r.y0).max(1.0);
                let same_line = (g.r.y0 - p.r.y0).abs() < 0.5 * h && g.r.x0 >= p.r.x0 - 1.0;
                if !same_line {
                    t.push('\n');
                    b.push("0".into());
                } else if g.r.x0 - p.r.x1 > 0.15 * h && !p.ch.ends_with(' ') && !g.ch.starts_with(' ') {
                    t.push(' ');
                    b.push("0".into());
                }
            }
            let bx = format!("[{:.1},{:.1},{:.1},{:.1}]", g.r.x0, g.r.y0, g.r.x1, g.r.y1);
            for ch in g.ch.chars() {
                t.push(ch);
                b.push(bx.clone());
            }
            prev = Some(g);
        }
        if k > 0 {
            out.push(',');
        }
        out.push_str(&format!("{{\"t\":\"{}\",\"b\":[{}]}}", esc(&t), b.join(",")));
    }
    out.push_str("]}");
    out
}

#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub unsafe extern "C" fn rc_glyphs(p: *const u8, len: usize) -> *const u8 {
    let bytes = std::slice::from_raw_parts(p, len);
    wasm_set_out(glyph_json(bytes))
}
