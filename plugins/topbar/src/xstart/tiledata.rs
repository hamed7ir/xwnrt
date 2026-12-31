//! topbar live tiles: the data side. NO topbar dependencies (std and windows-sys only), so a small console program can
//! include this file with #[path] and run it against the real notification database.
//!
//! * `read_db`: Windows' own notification database (%LOCALAPPDATA%\Microsoft\Windows\Notifications\wpndatabase.db, SQLite
//!   in WAL mode) read through the system's winsqlite3.dll, loaded at run time (it may be missing: then `read_db` is an
//!   Err and the source is simply off). Opened READ-ONLY, closed right after the read.
//! * `parse_xml`, `parse_tile`, `parse_badge`: a small XML parser and the tile / badge payloads (legacy templates such as
//!   TileSquare150x150Text01 / TileWide310x150PeekImageAndText01 and adaptive ones: TileMedium / TileWide / TileLarge with
//!   text hint-style, hint-wrap, hint-maxLines, group / subgroup, image placement background / peek / inline).
//! * `build`: database rows -> per app (lower-case AUMID) the tile queue (at most 5 notifications, newest first) and badge.
//! * the feed folder (a source for mods and scripts), `parse_feed` / `read_feed_dir`. FORMAT: %APPDATA%\WinRust\tiles\
//!   holds one small text file per app. The file name (without .txt) is the app's name, "Microsoft Edge.txt"; a line
//!   "app=<name or full path of the shortcut>" overrides it. Faces are separated by blank lines. Inside a face:
//!     "# text"      a big line (title)          "text"      a line (the first one stands out, the rest wrap)
//!     ". text"      a small line (caption)      "image=C:\pics\a.jpg"  a picture behind the text
//!     "peek=<file>" a picture that slides away to show the text (own face before it)
//!   and "badge=N" (a number) or "badge=<glyph name>" (alert, attention, available ...) anywhere in the file.
//! Written for WinRust RT (MIT OR Apache-2.0).
#![allow(dead_code)]
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- model

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Caption,
    Body,
    Base,
    Subtitle,
    Title,
    Subheader,
    Header,
}

impl Style {
    /// Windows' tile typography at a 150 px tile: (pixel height, weight).
    pub fn spec(self) -> (i32, i32) {
        match self {
            Style::Caption => (12, 400),
            Style::Body => (15, 400),
            Style::Base => (15, 600),
            Style::Subtitle => (20, 400),
            Style::Title => (24, 300),
            Style::Subheader => (34, 300),
            Style::Header => (46, 300),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Line {
    pub text: String,
    pub style: Style,
    pub subtle: bool,
    pub wrap: bool,
    pub max_lines: u8, // 0 = as many as fit
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Background,
    Peek,
    Inline,
}

#[derive(Clone, Debug)]
pub struct Img {
    pub path: String, // a local file, resolved
    pub place: Place,
    pub overlay: u8,  // 0..100: how much the picture darkens under text
    pub idx: usize,   // index into the loaded pictures (usize::MAX: not loaded), set by the reader
}

#[derive(Clone, Debug, Default)]
pub struct Face {
    pub lines: Vec<Line>,
    pub image: Option<Img>,
    pub brand: bool, // show the app's name at the bottom
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Glyph {
    Activity,
    Alert,
    Alarm,
    Attention,
    Available,
    Away,
    Busy,
    Error,
    NewMessage,
    Paused,
    Playing,
    Unavailable,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Badge {
    None,
    Num(u32),
    Glyph(Glyph),
}

/// Built-in dynamic live tile kinds (configurable via `builtin=...` or `nowplaying=1` in custom feed files).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Builtin {
    NowPlaying,
    Clock,
    Calendar,
    SysMon,
    Battery,
    Storage,
    Network,
}

/// What one app shows: faces per tile size (0 medium, 1 wide, 2 large), badge, and optional built-in dynamic mode.
#[derive(Clone, Debug, Default)]
pub struct AppTiles {
    pub faces: [Vec<Face>; 3],
    pub badge: Option<Badge>,
    pub builtin: Option<Builtin>,
}

impl AppTiles {
    pub fn has_faces(&self) -> bool {
        self.faces.iter().any(|f| !f.is_empty())
    }
    /// Faces for tile size index `si` (0=Medium, 1=Wide, 2=Large), falling back to the nearest
    /// populated size when an app (especially WinRT 8.1 apps) only publishes one or two templates.
    pub fn faces_for(&self, si: usize) -> &[Face] {
        let order: [usize; 3] = match si {
            0 => [0, 1, 2],
            1 => [1, 0, 2],
            _ => [2, 1, 0],
        };
        for i in order {
            if !self.faces[i].is_empty() {
                return &self.faces[i];
            }
        }
        &[]
    }
}

// ---------------------------------------------------------------- XML

#[derive(Clone, Debug, Default)]
pub struct Node {
    pub name: String, // lower case, without a namespace prefix
    pub attrs: Vec<(String, String)>, // names lower case
    pub kids: Vec<Node>,
    pub text: String,
}

impl Node {
    pub fn attr(&self, n: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.0 == n).map(|a| a.1.as_str())
    }
    pub fn find(&self, n: &str) -> Option<&Node> {
        self.kids.iter().find(|k| k.name == n)
    }
}

fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut o = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        o.push_str(&rest[..p]);
        rest = &rest[p..];
        let Some(e) = rest.find(';').filter(|&e| e <= 10) else {
            o.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..e];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32),
            _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => o.push(c),
            None => o.push_str(&rest[..=e]),
        }
        rest = &rest[e + 1..];
    }
    o.push_str(rest);
    o
}

fn local_name(n: &str) -> String {
    n.rsplit(':').next().unwrap_or(n).to_ascii_lowercase()
}

/// Parses one XML document (no DTD, no schema); returns the root element. Depth is limited.
pub fn parse_xml(s: &str) -> Option<Node> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut stack: Vec<Node> = Vec::new();
    let mut root: Option<Node> = None;
    while i < b.len() {
        if b[i] != b'<' {
            let e = s[i..].find('<').map(|p| i + p).unwrap_or(b.len());
            if let Some(top) = stack.last_mut() {
                let t = unescape(&s[i..e]);
                top.text.push_str(t.trim());
            }
            i = e;
            continue;
        }
        let rest = &s[i..];
        if rest.starts_with("<!--") {
            i += rest.find("-->").map(|p| p + 3)?;
        } else if rest.starts_with("<![CDATA[") {
            let e = rest.find("]]>")?;
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&rest[9..e]);
            }
            i += e + 3;
        } else if rest.starts_with("<?") || rest.starts_with("<!") {
            i += rest.find('>')? + 1;
        } else if rest.starts_with("</") {
            let e = rest.find('>')?;
            let n = stack.pop()?;
            if n.name != local_name(rest[2..e].trim()) {
                return None;
            }
            match stack.last_mut() {
                Some(p) => p.kids.push(n),
                None => {
                    root = Some(n);
                    break;
                }
            }
            i += e + 1;
        } else {
            // a start tag: name, attributes, "/>" or ">"
            let mut j = i + 1;
            let ns = j;
            while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' && b[j] != b'/' {
                j += 1;
            }
            let mut node = Node { name: local_name(&s[ns..j]), ..Default::default() };
            if node.name.is_empty() {
                return None;
            }
            let mut selfclose = false;
            loop {
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= b.len() {
                    return None;
                }
                if b[j] == b'>' {
                    j += 1;
                    break;
                }
                if b[j] == b'/' {
                    selfclose = true;
                    j += 1;
                    continue;
                }
                let an = j;
                while j < b.len() && b[j] != b'=' && !b[j].is_ascii_whitespace() && b[j] != b'>' && b[j] != b'/' {
                    j += 1;
                }
                let name = local_name(&s[an..j]);
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                let mut val = String::new();
                if j < b.len() && b[j] == b'=' {
                    j += 1;
                    while j < b.len() && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    let q = *b.get(j)?;
                    if q != b'"' && q != b'\'' {
                        return None;
                    }
                    let e = s[j + 1..].find(q as char)? + j + 1;
                    val = unescape(&s[j + 1..e]);
                    j = e + 1;
                }
                if name.is_empty() {
                    return None;
                }
                node.attrs.push((name, val));
            }
            i = j;
            if selfclose {
                match stack.last_mut() {
                    Some(p) => p.kids.push(node),
                    None => {
                        root = Some(node);
                        break;
                    }
                }
            } else {
                if stack.len() >= 40 {
                    return None;
                }
                stack.push(node);
            }
        }
    }
    root
}

/// Payload bytes -> text (UTF-8, or UTF-16 with or without a byte order mark).
pub fn decode_payload(b: &[u8]) -> String {
    if b.len() >= 2 && ((b[0] == 0xFF && b[1] == 0xFE) || (b.len() >= 4 && b[1] == 0 && b[3] == 0 && b[0] != 0)) {
        let s = if b[0] == 0xFF { &b[2..] } else { b };
        let u: Vec<u16> = s.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    if b.len() >= 2 && b[0] == 0xFE && b[1] == 0xFF {
        let u: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    let s = if b.starts_with(&[0xEF, 0xBB, 0xBF]) { &b[3..] } else { b };
    String::from_utf8_lossy(s).into_owned()
}

// ---------------------------------------------------------------- tile payloads

fn parse_style(s: &str) -> (Style, bool) {
    let l = s.to_ascii_lowercase();
    let subtle = l.ends_with("subtle");
    let l = l.trim_end_matches("subtle").trim_end_matches("numeral");
    let st = match l {
        "body" => Style::Body,
        "base" => Style::Base,
        "subtitle" => Style::Subtitle,
        "title" => Style::Title,
        "subheader" => Style::Subheader,
        "header" => Style::Header,
        _ => Style::Caption,
    };
    (st, subtle)
}

/// Cached package install directories per lower-case family name so `resolve_ms_appx` never
/// repeats Appx RPCs across thousands of `wpndatabase.db` rows on ARM32 15035.
fn cached_pkg_dirs(family: &str) -> Vec<PathBuf> {
    use std::sync::{LazyLock, Mutex};
    use windows_sys::Win32::Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily};
    static CACHE: LazyLock<Mutex<HashMap<String, Vec<PathBuf>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    let key = family.to_ascii_lowercase();
    if let Ok(g) = CACHE.lock() {
        if let Some(v) = g.get(&key) {
            return v.clone();
        }
    }
    let mut dirs = Vec::new();
    let fam_w: Vec<u16> = family.encode_utf16().chain([0]).collect();
    let mut count = 0u32;
    let mut len = 0u32;
    unsafe {
        GetPackagesByPackageFamily(fam_w.as_ptr(), &mut count, std::ptr::null_mut(), &mut len, std::ptr::null_mut());
        if count > 0 && count <= 64 && len > 0 && len <= 1 << 20 {
            let mut names = vec![std::ptr::null_mut::<u16>(); count as usize];
            let mut buf = vec![0u16; len as usize];
            if GetPackagesByPackageFamily(fam_w.as_ptr(), &mut count, names.as_mut_ptr(), &mut len, buf.as_mut_ptr()) == 0 {
                for i in 0..(count as usize).min(names.len()) {
                    if names[i].is_null() {
                        break;
                    }
                    let mut path = [0u16; 1024];
                    let mut plen = path.len() as u32;
                    if GetPackagePathByFullName(names[i], &mut plen, path.as_mut_ptr()) == 0 {
                        let n = (plen as usize).min(path.len());
                        let s = String::from_utf16_lossy(&path[..n]).trim_end_matches('\0').to_string();
                        if !s.is_empty() {
                            dirs.push(PathBuf::from(s));
                        }
                    }
                }
            }
        }
    }
    if let Ok(mut g) = CACHE.lock() {
        if g.len() > 256 {
            g.clear();
        }
        g.insert(key, dirs.clone());
    }
    dirs
}

/// Resolves a `ms-appx:///...` relative path inside the app's own installed package folder.
fn resolve_ms_appx(family: &str, tail: &str) -> Option<PathBuf> {
    if family.is_empty() || family.contains(['\\', '/', ':']) {
        return None;
    }
    let rel = tail.trim_start_matches(['/', '\\']).replace('/', "\\");
    if rel.is_empty() || has_parent_dir(Path::new(&rel)) || rel.contains(':') {
        return None;
    }
    for dir in cached_pkg_dirs(family) {
        let cand = dir.join(&rel);
        if cand.starts_with(&dir) && cand.is_file() {
            return Some(cand);
        }
        // Try common .scale-* filename qualifiers and scale-* subdirectories for WinRT 8.1 assets.
        if let (Some(parent), Some(stem), Some(ext)) = (cand.parent(), cand.file_stem().and_then(|s| s.to_str()), cand.extension().and_then(|s| s.to_str())) {
            let fname = format!("{stem}.{ext}");
            for sc in ["scale-180", "scale-140", "scale-100", "scale-200", "scale-150", "scale-125"] {
                let v = parent.join(format!("{stem}.{sc}.{ext}"));
                if v.starts_with(&dir) && v.is_file() {
                    return Some(v);
                }
                let sv = parent.join(sc).join(&fname);
                if sv.starts_with(&dir) && sv.is_file() {
                    return Some(sv);
                }
            }
        }
    }
    None
}

fn percent_decode_utf8(raw: &str) -> String {
    let b = raw.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = |c: u8| match c {
                b'0'..=b'9' => Some(c - b'0'),
                b'a'..=b'f' => Some(c - b'a' + 10),
                b'A'..=b'F' => Some(c - b'A' + 10),
                _ => None,
            };
            if let (Some(hi), Some(lo)) = (h(b[i + 1]), h(b[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.replace("%20", " "))
}

fn has_parent_dir(p: &Path) -> bool {
    p.components().any(|c| matches!(c, std::path::Component::ParentDir))
}

fn clean_uri_tail(raw: &str) -> String {
    let stripped = raw.split(['?', '#']).next().unwrap_or(raw);
    percent_decode_utf8(stripped).replace('/', "\\").trim_start_matches('\\').to_string()
}

/// Resolves an image source to a local file: ms-appdata:///local|localcache|roaming|temp/... (through the package
/// family and `packages`: %LOCALAPPDATA%\Packages) and ms-appx:///... / ms-appx://<pkg>/... (inside the app's own
/// package folder). Plain paths and file:/// are allowed when `allow_files`, or when they point strictly inside
/// `%LOCALAPPDATA%\Packages\<family>\` (used by some WinRT 8.0 apps). UNC paths, parent-dir traversal and http(s)
/// are never resolved.
pub fn resolve_image(src: &str, base: &str, family: &str, packages: &Path, allow_files: bool) -> Option<String> {
    let src = src.trim();
    if src.is_empty() || src.starts_with("\\\\") || src.starts_with("//") {
        return None;
    }
    let mut s = src.to_string();
    let low = s.to_ascii_lowercase();
    if !low.contains("://") && !(s.len() > 2 && s.as_bytes()[1] == b':') && !base.is_empty() {
        let t = s.trim_start_matches('/');
        s = if base.ends_with('/') { format!("{base}{t}") } else { format!("{base}/{t}") };
    }
    let low = s.to_ascii_lowercase();
    let p = if let Some(r) = low.strip_prefix("ms-appdata:///").or_else(|| low.strip_prefix("ms-appdata://")) {
        let r_trimmed = r.trim_start_matches(['/', '\\']);
        let (dir, rest) = r_trimmed.split_once(['/', '\\'])?;
        let sub = match dir {
            "local" => "LocalState",
            "localcache" => "LocalCache",
            "roaming" => "RoamingState",
            "temp" => "TempState",
            _ => return None,
        };
        if family.is_empty() || family.contains(['\\', '/', ':']) || has_parent_dir(Path::new(family)) {
            return None;
        }
        let tail = clean_uri_tail(&s[s.len() - rest.len()..]);
        if tail.is_empty() || has_parent_dir(Path::new(&tail)) || tail.contains(':') {
            return None;
        }
        let dir = packages.join(family).join(sub);
        let p = dir.join(&tail);
        if !p.starts_with(&dir) {
            return None;
        }
        p
    } else if let Some(r) = low.strip_prefix("ms-appx:///") {
        let tail = clean_uri_tail(&s[s.len() - r.len()..]);
        resolve_ms_appx(family, &tail)?
    } else if let Some(r) = low.strip_prefix("ms-appx://") {
        // Two-slash form: ms-appx://<package>/Assets/... -> drop host segment and resolve inside package folder.
        let (_, rest) = r.split_once(['/', '\\'])?;
        let tail = clean_uri_tail(&s[s.len() - rest.len()..]);
        resolve_ms_appx(family, &tail)?
    } else if !allow_files && !low.contains("://") && !(s.len() > 2 && s.as_bytes()[1] == b':') {
        let tail = clean_uri_tail(&s);
        resolve_ms_appx(family, &tail)?
    } else {
        let cand = if let Some(r) = low.strip_prefix("file:///") {
            let dec = percent_decode_utf8(&s[s.len() - r.len()..]).replace('/', "\\");
            PathBuf::from(dec)
        } else if low.contains("://") {
            return None;
        } else if s.len() > 2 && s.as_bytes()[1] == b':' {
            PathBuf::from(s.replace('/', "\\"))
        } else {
            return None;
        };
        if has_parent_dir(&cand) {
            return None;
        }
        if !allow_files {
            if family.is_empty() || family.contains(['\\', '/', ':']) {
                return None;
            }
            let mut pkg_prefix = packages.join(family).to_string_lossy().replace('/', "\\").to_ascii_lowercase();
            if !pkg_prefix.ends_with('\\') {
                pkg_prefix.push('\\');
            }
            let cand_low = cand.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
            if !cand_low.starts_with(&pkg_prefix) {
                return None;
            }
        }
        cand
    };
    p.to_str().filter(|p| !p.starts_with("\\\\")).map(str::to_string)
}

fn collect<'a>(n: &'a Node, texts: &mut Vec<&'a Node>, imgs: &mut Vec<&'a Node>) {
    for k in &n.kids {
        match k.name.as_str() {
            "text" => texts.push(k),
            "image" => imgs.push(k),
            "group" | "subgroup" => collect(k, texts, imgs),
            _ => {}
        }
    }
}

/// The template name without its size ("tilesquare150x150text01" -> "text01"; the Windows 8 names too: "tilesquaretext01",
/// "tilewidepeekimageandtext01"); None for the adaptive ones (TileSmall / TileMedium / TileWide / TileLarge).
fn legacy_kind(tpl: &str) -> Option<&str> {
    let t = tpl.strip_prefix("tile")?;
    if matches!(t, "small" | "medium" | "wide" | "large") || t.starts_with("medium") || t.starts_with("large") {
        return None;
    }
    if let Some(d) = t.find(|c: char| c.is_ascii_digit()) {
        let after = &t[d..];
        if let Some(x) = after.find('x') {
            let tail = &after[x + 1..];
            let e = tail.find(|c: char| !c.is_ascii_digit()).unwrap_or(tail.len());
            return Some(&tail[e..]);
        }
    }
    t.strip_prefix("square").or_else(|| t.strip_prefix("wide"))
}

fn num_text(t: &Node) -> String {
    t.text.clone()
}

fn legacy_style(kind: &str, i: usize, n: usize) -> (Style, bool, u8) {
    let k = kind
        .trim_start_matches("peekimageand")
        .trim_start_matches("imageand")
        .trim_start_matches("smallimagesand")
        .trim_start_matches("smallimageand");
    match k {
        k if k.starts_with("block") => (if i == 0 { Style::Header } else { Style::Caption }, false, 1),
        "text02" => (if i == 0 { Style::Title } else { Style::Body }, i > 0, 0),
        "text03" => (Style::Body, false, 1),
        "text04" => (Style::Body, true, 0),
        "text05" | "text06" | "text07" | "text08" => (Style::Body, false, 1),
        _ if n == 1 => (Style::Body, true, 0),
        _ if i > 0 && n == 2 => (Style::Body, true, 0),
        _ => (if i == 0 { Style::Base } else { Style::Body }, false, 1),
    }
}

fn tile_size_of_template(tpl: &str) -> Option<usize> {
    if tpl.contains("310x310") || tpl.starts_with("tilelarge") {
        Some(2)
    } else if tpl.contains("310x150") || tpl.starts_with("tilewide") {
        Some(1)
    } else if tpl.contains("150x150") || tpl.starts_with("tilemedium") || (tpl.starts_with("tilesquare") && !tpl.contains("71x71")) {
        Some(0)
    } else {
        None
    }
}

/// One tile notification: the faces it gives per size (medium, wide, large). A peek image makes two faces: the picture,
/// then the text.
pub fn parse_tile(xml: &str, family: &str, packages: &Path) -> Option<[Vec<Face>; 3]> {
    let root = parse_xml(xml)?;
    if root.name != "tile" {
        return None;
    }
    let visual = root.find("visual")?;
    let vbase = visual.attr("baseuri").unwrap_or("").to_string();
    let vbrand = !visual.attr("branding").is_some_and(|b| b.eq_ignore_ascii_case("none"));
    let mut out: [Vec<Face>; 3] = Default::default();
    for b in visual.kids.iter().filter(|k| k.name == "binding") {
        let primary_tpl = b.attr("template").unwrap_or("").to_ascii_lowercase();
        let fallback_tpl = b.attr("fallback").unwrap_or("").to_ascii_lowercase();
        let (tpl, size) = match tile_size_of_template(&primary_tpl) {
            Some(sz) => (primary_tpl, sz),
            None => match tile_size_of_template(&fallback_tpl) {
                Some(sz) => (fallback_tpl, sz),
                None => continue,
            },
        };
        let base = b.attr("baseuri").map(str::to_string).unwrap_or_else(|| vbase.clone());
        let brand = vbrand && !b.attr("branding").is_some_and(|x| x.eq_ignore_ascii_case("none"));
        let kind = legacy_kind(&tpl);
        let (mut texts, mut imgs) = (Vec::new(), Vec::new());
        collect(b, &mut texts, &mut imgs);
        if kind.is_some() {
            texts.sort_by_key(|t| t.attr("id").and_then(|i| i.parse::<u32>().ok()).unwrap_or(0));
            imgs.sort_by_key(|t| t.attr("id").and_then(|i| i.parse::<u32>().ok()).unwrap_or(0));
        }
        let n = texts.len();
        let mut lines = Vec::new();
        for (i, t) in texts.iter().enumerate() {
            let text = num_text(t);
            if text.is_empty() {
                continue;
            }
            let l = match kind {
                Some(k) => {
                    let (style, wrap, max) = legacy_style(k, i, n);
                    Line { text, style, subtle: false, wrap, max_lines: max }
                }
                None => {
                    let (style, subtle) = parse_style(t.attr("hint-style").unwrap_or(""));
                    let wrap = t.attr("hint-wrap").is_some_and(|w| w.eq_ignore_ascii_case("true"));
                    let max = t.attr("hint-maxlines").and_then(|m| m.parse::<u8>().ok()).unwrap_or(0);
                    Line { text, style, subtle, wrap, max_lines: if wrap { max } else { 1 } }
                }
            };
            lines.push(l);
        }
        // the picture: the first one that resolves to a local file
        let mut image: Option<Img> = None;
        for im in &imgs {
            let place = match kind {
                Some(k) if k.starts_with("peek") => Place::Peek,
                Some(k) if k.starts_with("smallimage") => Place::Inline,
                Some(_) => Place::Background,
                None => match im.attr("placement").map(|p| p.to_ascii_lowercase()).as_deref() {
                    Some("background") | Some("hero") => Place::Background,
                    Some("peek") => Place::Peek,
                    _ => Place::Inline,
                },
            };
            let ibase = im.attr("baseuri").map(str::to_string).unwrap_or_else(|| base.clone());
            if let Some(path) = im.attr("src").and_then(|s| resolve_image(s, &ibase, family, packages, false)) {
                let overlay = im.attr("hint-overlay").and_then(|o| o.parse::<u8>().ok()).map(|o| o.min(100)).unwrap_or(20);
                image = Some(Img { path, place, overlay, idx: usize::MAX });
                break;
            }
        }
        let lone_image = kind.is_some_and(|k| k == "image" || k == "imagecollection");
        let faces = &mut out[size];
        match image {
            Some(im) if im.place == Place::Peek => {
                faces.push(Face { lines: Vec::new(), image: Some(Img { place: Place::Background, overlay: 0, ..im }), brand });
                if !lines.is_empty() {
                    faces.push(Face { lines, image: None, brand });
                }
            }
            Some(im) => faces.push(Face { lines: if lone_image { Vec::new() } else { lines }, image: Some(im), brand }),
            None if !lines.is_empty() => faces.push(Face { lines, image: None, brand }),
            None => {}
        }
    }
    Some(out)
}

pub fn glyph_by_name(n: &str) -> Option<Glyph> {
    Some(match n.to_ascii_lowercase().as_str() {
        "activity" => Glyph::Activity,
        "alert" => Glyph::Alert,
        "alarm" => Glyph::Alarm,
        "attention" => Glyph::Attention,
        "available" => Glyph::Available,
        "away" => Glyph::Away,
        "busy" => Glyph::Busy,
        "error" => Glyph::Error,
        "newmessage" => Glyph::NewMessage,
        "paused" => Glyph::Paused,
        "playing" => Glyph::Playing,
        "unavailable" => Glyph::Unavailable,
        _ => return None,
    })
}

/// A badge value: a number, a glyph name, or "none" (clears the badge).
pub fn parse_badge_value(v: &str) -> Option<Badge> {
    let v = v.trim();
    if v.eq_ignore_ascii_case("none") {
        return Some(Badge::None);
    }
    if let Ok(n) = v.parse::<u32>() {
        return Some(if n == 0 { Badge::None } else { Badge::Num(n) });
    }
    glyph_by_name(v).map(Badge::Glyph)
}

pub fn parse_badge(xml: &str) -> Option<Badge> {
    let r = parse_xml(xml)?;
    if r.name != "badge" {
        return None;
    }
    parse_badge_value(r.attr("value")?)
}

// ---------------------------------------------------------------- the notification database

pub struct Row {
    pub aumid: String,
    pub kind: String, // "tile" / "badge" / "toast"
    pub payload: Vec<u8>,
    pub expiry: i64,  // FILETIME (100 ns since 1601), 0 = none
    pub arrival: i64,
}

/// FILETIME of now.
pub fn now_filetime() -> i64 {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    (s + 11_644_473_600) * 10_000_000
}

pub fn db_path() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Microsoft\\Windows\\Notifications\\wpndatabase.db")
}

type Open = unsafe extern "C" fn(*const u8, *mut *mut c_void, i32, *const u8) -> i32;
type Close = unsafe extern "C" fn(*mut c_void) -> i32;
type Prep = unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut *mut c_void, *mut *const u8) -> i32;
type Step = unsafe extern "C" fn(*mut c_void) -> i32;
type ColText = unsafe extern "C" fn(*mut c_void, i32) -> *const u8;
type ColBlob = unsafe extern "C" fn(*mut c_void, i32) -> *const c_void;
type ColInt = unsafe extern "C" fn(*mut c_void, i32) -> i32;
type ColI64 = unsafe extern "C" fn(*mut c_void, i32) -> i64;
type Busy = unsafe extern "C" fn(*mut c_void, i32) -> i32;

struct Sql {
    open: Open,
    close: Close,
    prep: Prep,
    step: Step,
    fin: Step,
    text: ColText,
    blob: ColBlob,
    bytes: ColInt,
    i64: ColI64,
    busy: Busy,
}

fn load_sql() -> Option<&'static Sql> {
    static SQL: std::sync::OnceLock<Option<Sql>> = std::sync::OnceLock::new();
    SQL.get_or_init(load_sql_now).as_ref()
}

fn load_sql_now() -> Option<Sql> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW};
    unsafe {
        let name: Vec<u16> = "winsqlite3.dll".encode_utf16().chain([0]).collect();
        let lib = LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), 0x800); // LOAD_LIBRARY_SEARCH_SYSTEM32
        if lib.is_null() {
            return None;
        }
        macro_rules! f {
            ($n:literal) => {
                std::mem::transmute(GetProcAddress(lib, concat!($n, "\0").as_ptr())?)
            };
        }
        Some(Sql {
            open: f!("sqlite3_open_v2"),
            close: f!("sqlite3_close"),
            prep: f!("sqlite3_prepare_v2"),
            step: f!("sqlite3_step"),
            fin: f!("sqlite3_finalize"),
            text: f!("sqlite3_column_text"),
            blob: f!("sqlite3_column_blob"),
            bytes: f!("sqlite3_column_bytes"),
            i64: f!("sqlite3_column_int64"),
            busy: f!("sqlite3_busy_timeout"),
        })
    }
}

/// The rows of the given types (newest first), read read-only. Ok(empty) when this source does not exist (no system
/// SQLite, no database file: it is simply off). Err = it exists but is not readable right now (busy, locked, a copy in
/// flight ...): the caller keeps what it had and tries again at the next read.
pub fn read_db(path: &Path, types: &[&str]) -> Result<Vec<Row>, String> {
    let Some(q) = load_sql() else { return Ok(Vec::new()) };
    if !path.exists() {
        return Ok(Vec::new());
    }
    let mut file = path.to_str().ok_or("path")?.as_bytes().to_vec();
    file.push(0);
    let list: Vec<String> = types.iter().filter(|t| t.chars().all(|c| c.is_ascii_alphanumeric())).map(|t| format!("'{}'", t.to_ascii_lowercase())).collect();
    let sql = format!(
        "SELECT h.PrimaryId, n.Type, n.Payload, n.ExpiryTime, n.ArrivalTime FROM Notification n JOIN NotificationHandler h ON n.HandlerId = h.RecordId WHERE LOWER(n.Type) IN ({}) ORDER BY n.ArrivalTime DESC LIMIT 3000\0",
        list.join(",")
    );
    unsafe {
        let mut db: *mut c_void = std::ptr::null_mut();
        let mut rc = (q.open)(file.as_ptr(), &mut db, 1, std::ptr::null()); // SQLITE_OPEN_READONLY
        if rc != 0 || db.is_null() {
            if !db.is_null() {
                (q.close)(db);
                db = std::ptr::null_mut();
            }
            // WAL fallback when WpnUserService holds wpndatabase.db locked on ARM32 15035.
            let uri = format!("file:{}?mode=ro&immutable=1\0", path.to_string_lossy().replace('\\', "/"));
            rc = (q.open)(uri.as_ptr(), &mut db, 0x41, std::ptr::null()); // SQLITE_OPEN_READONLY | SQLITE_OPEN_URI
            if rc != 0 || db.is_null() {
                if !db.is_null() {
                    (q.close)(db);
                }
                return Err(format!("open {rc}"));
            }
        }
        (q.busy)(db, 250);
        let mut st: *mut c_void = std::ptr::null_mut();
        let rc = (q.prep)(db, sql.as_ptr(), -1, &mut st, std::ptr::null_mut());
        if rc != 0 || st.is_null() {
            (q.close)(db);
            return Err(format!("prepare {rc}"));
        }
        let mut rows = Vec::new();
        let res = loop {
            match (q.step)(st) {
                100 => {
                    let s = |c: i32| {
                        let p = (q.text)(st, c);
                        if p.is_null() { String::new() } else { std::ffi::CStr::from_ptr(p as *const _).to_string_lossy().into_owned() }
                    };
                    let n = (q.bytes)(st, 2).clamp(0, 256 * 1024) as usize;
                    let bp = (q.blob)(st, 2) as *const u8;
                    let payload = if bp.is_null() || n == 0 { Vec::new() } else { std::slice::from_raw_parts(bp, n).to_vec() };
                    rows.push(Row { aumid: s(0), kind: s(1), payload, expiry: (q.i64)(st, 3), arrival: (q.i64)(st, 4) });
                }
                101 => break Ok(()),
                rc => break Err(format!("step {rc}")),
            }
        };
        (q.fin)(st);
        (q.close)(db);
        res.map(|_| rows)
    }
}

/// AUMID of "family!app" -> its package family (also accepts bare PackageFamilyName from WinRT 8.0/8.1 handlers).
pub fn family_of(aumid: &str) -> &str {
    if let Some((fam, _)) = aumid.split_once('!') {
        fam
    } else if aumid.contains('_') && !aumid.contains(['\\', '/', ':']) {
        aumid
    } else {
        ""
    }
}

/// Parses a Windows `<toast>` XML notification as a fallback live-tile face (text lines + optional hero/appLogoOverride image).
pub fn parse_toast(xml: &str, family: &str, packages: &Path) -> Option<Face> {
    let root = parse_xml(xml)?;
    if root.name != "toast" {
        return None;
    }
    let visual = root.find("visual")?;
    let binding = visual.find("binding")?;
    let mut lines: Vec<Line> = Vec::new();
    let mut image: Option<Img> = None;
    let mut stack: Vec<&Node> = vec![binding];
    while let Some(n) = stack.pop() {
        for k in n.kids.iter().rev() {
            stack.push(k);
        }
        if n.name == "text" {
            let t = n.text.trim();
            if !t.is_empty() && lines.len() < 4 {
                let first = lines.is_empty();
                lines.push(Line {
                    text: t.to_string(),
                    style: if first { Style::Base } else { Style::Body },
                    subtle: !first && lines.len() >= 2,
                    wrap: true,
                    max_lines: if first { 2 } else { 3 },
                });
            }
        } else if n.name == "image" && image.is_none() {
            let placement = n.attr("placement").unwrap_or("");
            let place = if placement.eq_ignore_ascii_case("hero") {
                Place::Background
            } else if placement.eq_ignore_ascii_case("applogooverride") {
                Place::Inline
            } else {
                Place::Inline
            };
            if let Some(src) = n.attr("src") {
                if let Some(p) = resolve_image(src, "", family, packages, false) {
                    image = Some(Img { path: p, place, overlay: 30, idx: usize::MAX });
                }
            }
        }
    }
    if lines.is_empty() && image.is_none() {
        return None;
    }
    Some(Face { lines, image, brand: true })
}

/// Database rows -> per app (lower-case AUMID) the tile queue and the badge. Expired rows are skipped, newest first, at
/// most 5 tile notifications per app. Apps with no explicit `"tile"` notifications fall back to up to 5 recent `"toast"` rows.
pub fn build(rows: &[Row], now: i64, packages: &Path) -> HashMap<String, AppTiles> {
    let mut m: HashMap<String, AppTiles> = HashMap::new();
    let mut count: HashMap<String, u8> = HashMap::new();
    let mut toasts: HashMap<String, Vec<Face>> = HashMap::new();
    let mut ordered: Vec<&Row> = rows.iter().collect();
    ordered.sort_by(|a, b| b.arrival.cmp(&a.arrival));
    for r in ordered {
        if r.expiry > 0 && r.expiry < now {
            continue;
        }
        let key = r.aumid.to_ascii_lowercase();
        let xml = decode_payload(&r.payload);
        match r.kind.to_ascii_lowercase().as_str() {
            "tile" => {
                let c = count.entry(key.clone()).or_insert(0);
                if *c >= 5 {
                    continue;
                }
                if let Some(f) = parse_tile(&xml, family_of(&r.aumid), packages) {
                    *c += 1;
                    let e = m.entry(key).or_default();
                    for (i, v) in f.into_iter().enumerate() {
                        e.faces[i].extend(v);
                    }
                }
            }
            "badge" => {
                let e = m.entry(key).or_default();
                if e.badge.is_none() {
                    e.badge = parse_badge(&xml);
                }
            }
            "toast" => {
                let list = toasts.entry(key).or_default();
                if list.len() < 5 {
                    if let Some(f) = parse_toast(&xml, family_of(&r.aumid), packages) {
                        list.push(f);
                    }
                }
            }
            _ => {}
        }
    }
    for (key, tfaces) in toasts {
        if tfaces.is_empty() {
            continue;
        }
        let e = m.entry(key).or_default();
        if !e.has_faces() {
            for slot in e.faces.iter_mut() {
                slot.extend(tfaces.iter().cloned());
            }
        }
    }
    m.retain(|_, v| v.has_faces() || matches!(v.badge, Some(b) if b != Badge::None));
    for v in m.values_mut() {
        if v.badge == Some(Badge::None) {
            v.badge = None;
        }
    }
    m
}

// ---------------------------------------------------------------- custom live-tile sources (Metrology-inspired)

fn parse_gallery_faces(dir_str: &str) -> Vec<Face> {
    let dir = Path::new(dir_str.trim());
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png" | "bmp"))
        })
        .take(32)
        .collect();
    paths.sort();
    paths
        .into_iter()
        .take(5)
        .filter_map(|p| {
            let s = p.to_str()?;
            let resolved = resolve_image(s, "", "", Path::new(""), true)?;
            Some(Face {
                lines: Vec::new(),
                image: Some(Img { path: resolved, place: Place::Background, overlay: 15, idx: usize::MAX }),
                brand: true,
            })
        })
        .collect()
}

fn parse_notes_text(text: &str) -> Vec<Face> {
    let mut faces = Vec::new();
    let mut cur = Face { brand: true, ..Default::default() };
    let push = |cur: &mut Face, faces: &mut Vec<Face>| {
        let f = std::mem::replace(cur, Face { brand: true, ..Default::default() });
        if !f.lines.is_empty() && faces.len() < 5 {
            faces.push(f);
        }
    };
    for raw in text.lines() {
        let l = raw.trim();
        if l.is_empty() {
            push(&mut cur, &mut faces);
            continue;
        }
        if let Some(h) = l.strip_prefix("# ") {
            if !cur.lines.is_empty() {
                push(&mut cur, &mut faces);
            }
            cur.lines.push(Line { text: h.trim().to_string(), style: Style::Subtitle, subtle: false, wrap: true, max_lines: 2 });
        } else if let Some(h) = l.strip_prefix("## ") {
            cur.lines.push(Line { text: h.trim().to_string(), style: Style::Base, subtle: false, wrap: true, max_lines: 2 });
        } else if cur.lines.len() < 4 {
            let first = cur.lines.is_empty();
            cur.lines.push(Line {
                text: l.trim_start_matches(['-', '*', ' ']).to_string(),
                style: if first { Style::Base } else { Style::Body },
                subtle: false,
                wrap: true,
                max_lines: if first { 2 } else { 3 },
            });
        }
    }
    push(&mut cur, &mut faces);
    faces
}

fn parse_notes_faces(path_str: &str) -> Vec<Face> {
    let p = Path::new(path_str.trim());
    if p.is_file() {
        if std::fs::metadata(p).map(|m| m.len() <= 128 * 1024).unwrap_or(false) {
            if let Ok(b) = std::fs::read(p) {
                return parse_notes_text(&decode_payload(&b));
            }
        }
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(p) else { return Vec::new() };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|f| f.is_file() && f.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("txt")))
        .take(16)
        .collect();
    files.sort();
    let mut out = Vec::new();
    for f in files.into_iter().take(5) {
        if std::fs::metadata(&f).map(|m| m.len() <= 64 * 1024).unwrap_or(false) {
            if let Ok(b) = std::fs::read(&f) {
                if let Some(first) = parse_notes_text(&decode_payload(&b)).into_iter().next() {
                    out.push(first);
                }
            }
        }
    }
    out
}

fn format_ics_dt(raw: &str) -> String {
    let s = raw.trim().trim_end_matches('Z');
    if s.len() >= 8 && s[..8].chars().all(|c| c.is_ascii_digit()) {
        let date = format!("{}-{}-{}", &s[0..4], &s[4..6], &s[6..8]);
        if s.len() >= 13 && s.as_bytes()[8] == b'T' {
            return format!("{date} {}:{}", &s[9..11], &s[11..13]);
        }
        return date;
    }
    s.to_string()
}

pub fn parse_ics_text(text: &str) -> Vec<Face> {
    let mut faces = Vec::new();
    let mut in_event = false;
    let (mut summary, mut dtstart, mut location) = (String::new(), String::new(), String::new());
    for raw in text.lines() {
        let l = raw.trim();
        if l.eq_ignore_ascii_case("BEGIN:VEVENT") {
            in_event = true;
            summary.clear();
            dtstart.clear();
            location.clear();
        } else if l.eq_ignore_ascii_case("END:VEVENT") {
            if in_event && !summary.is_empty() && faces.len() < 5 {
                let mut lines = vec![Line { text: summary.clone(), style: Style::Base, subtle: false, wrap: true, max_lines: 2 }];
                if !dtstart.is_empty() {
                    lines.push(Line { text: format_ics_dt(&dtstart), style: Style::Caption, subtle: true, wrap: false, max_lines: 1 });
                }
                if !location.is_empty() {
                    lines.push(Line { text: location.clone(), style: Style::Caption, subtle: true, wrap: false, max_lines: 1 });
                }
                faces.push(Face { lines, image: None, brand: true });
            }
            in_event = false;
        } else if in_event {
            if let Some((k, v)) = l.split_once(':') {
                let key = k.split(';').next().unwrap_or(k).to_ascii_uppercase();
                match key.as_str() {
                    "SUMMARY" => summary = v.replace("\\,", ",").replace("\\n", " ").trim().to_string(),
                    "DTSTART" => dtstart = v.trim().to_string(),
                    "LOCATION" => location = v.replace("\\,", ",").trim().to_string(),
                    _ => {}
                }
            }
        }
    }
    faces
}

pub fn parse_rss_xml(xml: &str) -> Vec<Face> {
    let Some(root) = parse_xml(xml) else { return Vec::new() };
    let mut faces = Vec::new();
    let items: Vec<&Node> = if root.name == "feed" {
        root.kids.iter().filter(|k| k.name == "entry").collect()
    } else if let Some(ch) = root.find("channel") {
        ch.kids.iter().filter(|k| k.name == "item").collect()
    } else {
        root.kids.iter().filter(|k| k.name == "item" || k.name == "entry").collect()
    };
    for it in items.into_iter().take(5) {
        let title = it.find("title").map(|n| n.text.trim()).unwrap_or("");
        let desc = it.find("description").or_else(|| it.find("summary")).map(|n| n.text.trim()).unwrap_or("");
        if title.is_empty() && desc.is_empty() {
            continue;
        }
        let mut lines = Vec::new();
        if !title.is_empty() {
            lines.push(Line { text: title.to_string(), style: Style::Base, subtle: false, wrap: true, max_lines: 2 });
        }
        if !desc.is_empty() {
            lines.push(Line { text: desc.to_string(), style: Style::Caption, subtle: true, wrap: true, max_lines: 2 });
        }
        faces.push(Face { lines, image: None, brand: true });
    }
    faces
}

// ---------------------------------------------------------------- the feed folder

/// One feed file -> (the app it is for, what it shows).
pub fn parse_feed(file_stem: &str, text: &str) -> (String, AppTiles) {
    let mut app = file_stem.to_string();
    let mut t = AppTiles::default();
    let mut faces: Vec<Face> = Vec::new();
    let mut cur = Face { brand: true, ..Default::default() };
    let flush = |cur: &mut Face, faces: &mut Vec<Face>| {
        let f = std::mem::replace(cur, Face { brand: true, ..Default::default() });
        if !f.lines.is_empty() || f.image.is_some() {
            if f.image.as_ref().is_some_and(|i| i.place == Place::Peek) && !f.lines.is_empty() {
                faces.push(Face { lines: Vec::new(), image: f.image.map(|i| Img { place: Place::Background, overlay: 0, ..i }), brand: true });
                faces.push(Face { lines: f.lines, image: None, brand: true });
            } else {
                faces.push(f);
            }
        }
    };
    for raw in text.lines() {
        let l = raw.trim_start_matches('\u{feff}').trim_end();
        if l.trim().is_empty() {
            flush(&mut cur, &mut faces);
            continue;
        }
        let low = l.to_ascii_lowercase();
        if let Some(v) = low.strip_prefix("badge=") {
            t.badge = parse_badge_value(v);
        } else if low.starts_with("app=") {
            app = l[4..].trim().to_string();
        } else if low.starts_with("nowplaying=") {
            let v = l[11..].trim();
            if v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes") {
                t.builtin = Some(Builtin::NowPlaying);
            }
        } else if low.starts_with("builtin=") {
            t.builtin = match l[8..].trim().to_ascii_lowercase().as_str() {
                "nowplaying" => Some(Builtin::NowPlaying),
                "clock" => Some(Builtin::Clock),
                "calendar" => Some(Builtin::Calendar),
                "sysmon" => Some(Builtin::SysMon),
                "battery" => Some(Builtin::Battery),
                "storage" => Some(Builtin::Storage),
                "network" => Some(Builtin::Network),
                _ => None,
            };
        } else if low.starts_with("gallery=") {
            faces.extend(parse_gallery_faces(&l[8..]));
        } else if low.starts_with("notes=") {
            faces.extend(parse_notes_faces(&l[6..]));
        } else if low.starts_with("ics=") {
            let p = Path::new(l[4..].trim());
            if std::fs::metadata(p).map(|m| m.len() <= 256 * 1024).unwrap_or(false) {
                if let Ok(b) = std::fs::read(p) {
                    faces.extend(parse_ics_text(&decode_payload(&b)));
                }
            }
        } else if low.starts_with("rss=") {
            let p = Path::new(l[4..].trim());
            if std::fs::metadata(p).map(|m| m.len() <= 256 * 1024).unwrap_or(false) {
                if let Ok(b) = std::fs::read(p) {
                    faces.extend(parse_rss_xml(&decode_payload(&b)));
                }
            }
        } else if low.starts_with("image=") || low.starts_with("peek=") {
            let (k, v) = l.split_once('=').unwrap();
            let place = if k.eq_ignore_ascii_case("peek") { Place::Peek } else { Place::Background };
            if let Some(p) = resolve_image(v, "", "", Path::new(""), true) {
                cur.image = Some(Img { path: p, place, overlay: 25, idx: usize::MAX });
            }
        } else {
            let first = cur.lines.is_empty();
            let line = if let Some(s) = l.strip_prefix("# ") {
                Line { text: s.trim().to_string(), style: Style::Title, subtle: false, wrap: false, max_lines: 1 }
            } else if let Some(s) = l.strip_prefix(". ") {
                Line { text: s.trim().to_string(), style: Style::Caption, subtle: true, wrap: false, max_lines: 1 }
            } else if first {
                Line { text: l.trim().to_string(), style: Style::Base, subtle: false, wrap: true, max_lines: 2 }
            } else {
                Line { text: l.trim().to_string(), style: Style::Body, subtle: false, wrap: true, max_lines: 0 }
            };
            cur.lines.push(line);
        }
    }
    flush(&mut cur, &mut faces);
    for v in t.faces.iter_mut() {
        v.extend(faces.iter().take(5).cloned());
    }
    (app.to_lowercase(), t)
}

/// Every .txt in the feed folder, by lower-case app name or path.
pub fn read_feed_dir(dir: &Path) -> HashMap<String, AppTiles> {
    let mut m = HashMap::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return m };
    for e in rd.flatten().take(200) {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()).map(|x| x.eq_ignore_ascii_case("txt")) != Some(true) {
            continue;
        }
        if std::fs::metadata(&p).map(|m| m.len() > 64 * 1024).unwrap_or(true) {
            continue; // a feed file is a few lines
        }
        let Ok(text) = std::fs::read(&p).map(|b| decode_payload(&b)) else { continue };
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let (k, t) = parse_feed(stem, &text);
        if t.has_faces() || t.badge.is_some_and(|b| b != Badge::None) || t.builtin.is_some() {
            m.insert(k, t);
        }
    }
    m
}

// ---------------------------------------------------------------- self test (also run by the probe)

pub fn selftest() -> Result<(), String> {
    let pk = Path::new("C:\\L\\Packages");
    let chk = |c: bool, m: &str| if c { Ok(()) } else { Err(m.to_string()) };
    // legacy square text
    let f = parse_tile(
        r#"<tile><visual><binding template="TileSquare150x150Text01"><text id="1">Head &amp; one</text><text id="2">l2</text><text id="3">l3</text><text id="4">l4</text></binding></visual></tile>"#,
        "",
        pk,
    )
    .ok_or("legacy")?;
    chk(f[0].len() == 1 && f[0][0].lines.len() == 4 && f[0][0].lines[0].text == "Head & one" && f[0][0].lines[0].style == Style::Base, "legacy text01")?;
    chk(f[1].is_empty() && f[2].is_empty(), "legacy only medium")?;
    // wide with both bindings and a fallback; ids out of order
    let f = parse_tile(
        r#"<?xml version="1.0" encoding="utf-8"?><tile><visual branding="none"><binding template="TileSquare150x150Block" fallback="x"><text id="2">caption</text><text id="1">12</text></binding><binding template="TileWide310x150Text09"><text id="1">T</text><text id="2">B</text></binding></visual></tile>"#,
        "",
        pk,
    )
    .ok_or("wide")?;
    chk(f[0][0].lines[0].text == "12" && f[0][0].lines[0].style == Style::Header && !f[0][0].brand, "block order")?;
    chk(f[1][0].lines.len() == 2 && f[1][0].lines[1].wrap, "wide text09")?;
    // adaptive with groups, hints and an ms-appdata background image
    let f = parse_tile(
        r#"<tile><visual><binding template="TileWide" hint-lockDetailedStatus1="x"><image src="ms-appdata:///local/pic/a.jpg" placement="background" hint-overlay="40"/><group><subgroup><text hint-style="subtitle">Title</text><text hint-style="captionSubtle" hint-wrap="true" hint-maxLines="2">Long text</text></subgroup></group></binding><binding template="TileMedium"><text hint-style="base">m</text></binding><binding template="TileLarge"><image src="ms-appx:///x.png" placement="peek"/><text>l</text></binding></visual></tile>"#,
        "Fam.App_8wekyb",
        pk,
    )
    .ok_or("adaptive")?;
    let w = &f[1][0];
    chk(w.lines.len() == 2 && w.lines[0].style == Style::Subtitle && w.lines[1].subtle && w.lines[1].max_lines == 2, "adaptive lines")?;
    let im = w.image.as_ref().ok_or("adaptive image")?;
    chk(im.place == Place::Background && im.overlay == 40 && im.path == "C:\\L\\Packages\\Fam.App_8wekyb\\LocalState\\pic\\a.jpg", "ms-appdata resolved")?;
    chk(f[0][0].lines[0].style == Style::Base, "adaptive medium")?;
    chk(f[2].len() == 1 && f[2][0].image.is_none(), "unresolvable ms-appx dropped, text kept")?;
    // peek splits into picture + text
    let f = parse_tile(
        r#"<tile><visual><binding template="TileWide310x150PeekImageAndText01"><image id="1" src="ms-appdata:///local/a.png"/><text id="1">h</text></binding></visual></tile>"#,
        "Fam.App_x",
        pk,
    )
    .ok_or("peek")?;
    chk(f[1].len() == 2 && f[1][0].image.is_some() && f[1][0].lines.is_empty() && f[1][1].lines.len() == 1, "peek two faces")?;
    // Windows 8 names, an xmlns, and what a payload may not reference
    let f = parse_tile(
        r#"<tile xmlns:x="u"><visual version="1"><binding template="TileSquareText02"><text id="1">h</text><text id="2">b</text></binding><binding template="TileWideBlockAndText01"><text id="1">a</text><text id="2">b</text></binding><binding template="TileSquare310x310Text01"><text id="1">z</text></binding><binding template="TileSquare71x71Image"><image id="1" src="ms-appdata:///local/s.png"/></binding></visual></tile>"#,
        "Fam.App_x",
        pk,
    )
    .ok_or("win8")?;
    chk(f[0].len() == 1 && f[0][0].lines[0].style == Style::Title && f[1].len() == 1 && f[2].len() == 1, "win8 names")?;
    chk(resolve_image(r"C:\Windows\x.png", "", "F_x", pk, false).is_none(), "payload plain path refused")?;
    chk(resolve_image("file:///C:/x.png", "", "F_x", pk, false).is_none(), "payload file url refused")?;
    chk(resolve_image(r"\\srv\share\a.png", "", "F_x", pk, true).is_none(), "unc refused")?;
    chk(resolve_image("http://a/b.png", "", "F_x", pk, true).is_none(), "http not resolved")?;
    chk(resolve_image(r"C:\pics\a.png", "", "", pk, true).as_deref() == Some(r"C:\pics\a.png"), "feed plain path")?;
    // badges
    chk(parse_badge(r#"<badge value="7"/>"#) == Some(Badge::Num(7)), "badge number")?;
    chk(parse_badge("<badge value='newMessage' />") == Some(Badge::Glyph(Glyph::NewMessage)), "badge glyph")?;
    chk(parse_badge(r#"<badge value="0"/>"#) == Some(Badge::None), "badge zero")?;
    chk(parse_badge("<tile/>").is_none(), "badge wrong root")?;
    // xml robustness
    chk(parse_xml("<a><b></a>").is_none(), "mismatched")?;
    chk(parse_xml("<a x=1/>").is_none(), "unquoted attribute")?;
    chk(parse_xml("<a><!-- c --><![CDATA[1<2]]>x&#65;&#x42;</a>").map(|n| n.text) == Some("1<2xAB".to_string()), "cdata and entities")?;
    chk(decode_payload(&[0xFF, 0xFE, b'<', 0, b'a', 0, b'/', 0, b'>', 0]) == "<a/>", "utf16 bom")?;
    chk(decode_payload(&[b'<', 0, b'a', 0, b'/', 0, b'>', 0]) == "<a/>", "utf16 no bom")?;
    // feed
    let (app, t) = parse_feed("Microsoft Edge", "badge=3\n# Big\nsecond\n. small\n\nfirst of two\nbody\n");
    chk(app == "microsoft edge" && t.faces[0].len() == 2 && t.badge == Some(Badge::Num(3)), "feed")?;
    chk(t.faces[0][0].lines[0].style == Style::Title && t.faces[0][1].lines[0].style == Style::Base, "feed styles")?;
    // build: expired rows and the queue limit
    let mk = |kind: &str, xml: &str, exp: i64, arr: i64| Row { aumid: "Fam.App!App".into(), kind: kind.into(), payload: xml.as_bytes().to_vec(), expiry: exp, arrival: arr };
    let tile = r#"<tile><visual><binding template="TileMedium"><text>x</text></binding></visual></tile>"#;
    let mut rows: Vec<Row> = (0..8).map(|i| mk("tile", tile, 0, i)).collect();
    rows.push(mk("tile", tile, 5, 100)); // expired
    rows.push(mk("badge", r#"<badge value="4"/>"#, 0, 9));
    let m = build(&rows, 1000, pk);
    let a = m.get("fam.app!app").ok_or("build key")?;
    chk(a.faces[0].len() == 5 && a.badge == Some(Badge::Num(4)), "queue of five, badge")?;
    // toast fallback when an app has no explicit tile rows
    let toast_xml = r#"<toast><visual><binding template="ToastGeneric"><text>New Message</text><text>Hello from toast</text><image placement="hero" src="ms-appdata:///local/hero.png"/></binding></visual></toast>"#;
    let t_rows = vec![Row { aumid: "Toast.Only!App".into(), kind: "toast".into(), payload: toast_xml.as_bytes().to_vec(), expiry: 0, arrival: 10 }];
    let tm = build(&t_rows, 1000, pk);
    let ta = tm.get("toast.only!app").ok_or("toast fallback key")?;
    chk(ta.faces[0].len() == 1 && ta.faces[0][0].lines[0].text == "New Message" && ta.faces[0][0].image.is_some(), "toast fallback")?;
    // custom live-tile sources: nowplaying, ics, rss, notes
    let (_, np) = parse_feed("Spotify", "nowplaying=1\n");
    chk(np.builtin == Some(Builtin::NowPlaying), "nowplaying directive")?;
    let ics = parse_ics_text("BEGIN:VCALENDAR\nBEGIN:VEVENT\nSUMMARY:Team Sync\nDTSTART:20261230T140000Z\nLOCATION:Room 2\nEND:VEVENT\nEND:VCALENDAR\n");
    chk(ics.len() == 1 && ics[0].lines[0].text == "Team Sync" && ics[0].lines[1].text == "2026-12-30 14:00", "ics parse")?;
    let rss = parse_rss_xml("<rss><channel><item><title>Headline 1</title><description>Summary 1</description></item></channel></rss>");
    chk(rss.len() == 1 && rss[0].lines[0].text == "Headline 1", "rss parse")?;
    let notes = parse_notes_text("# Todo\n- Buy milk\n\nSecond note\n");
    chk(notes.len() == 2 && notes[0].lines[0].text == "Todo" && notes[1].lines[0].text == "Second note", "notes parse")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn all() {
        super::selftest().unwrap();
    }
}
