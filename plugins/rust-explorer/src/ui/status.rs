#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use winrust_common::{tf};

/// Item / selection counts and the sort order, along the bottom edge.
pub unsafe fn paint_status(h: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let wdc = BeginPaint(h, &mut ps);
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(h, &mut cr);
    let strip = rc(0, cr.bottom - sc(STATUS_H), cr.right, cr.bottom);
    let mut canvas = crate::glassbg::canvas(wdc, cr.right, strip.bottom - strip.top, true);
    let (dc, s) = match &canvas {
        Some(c) => (c.dc, rc(0, 0, strip.right, strip.bottom - strip.top)),
        None => (wdc, strip),
    };
    if !crate::glassbg::paint(dc, strip, s.left, s.top) {
        let bg = CreateSolidBrush(pal().bg);
        FillRect(dc, &s, bg);
        DeleteObject(bg);
    }
    winrust_common::style::backdrop(dc, s, sc(100) as f32 / 100.0);
    if let Some(c) = canvas.as_mut() { c.snapshot(); }
    fill(dc, rc(0, s.top, cr.right, s.top + 1), pal().line, 0); // hairline above the status line
    let snap = ST.with(|c| {
        c.try_borrow().ok().map(|s| {
            // selected count and the total size of the selected files
            let (mut n, mut bytes, mut i) = (0usize, 0u64, -1isize);
            loop {
                i = SendMessageW(s.list, LVM_GETNEXTITEM, i as usize, LVNI_SELECTED as isize);
                let Some(r) = usize::try_from(i).ok().and_then(|i| s.rows.get(i)) else { break };
                if r.hdr { continue; }
                n += 1;
                if r.size != SIZE_UNKNOWN { bytes += r.size; } // folders count once their size is known
            }
            let total = s.rows.iter().filter(|r| !r.hdr).count() + s.hidden.iter().map(Vec::len).sum::<usize>();
            (total, n, bytes, this_pc(&s.dir) && !searching())
        })
    });
    if let Some((n, sel, bytes, drives)) = snap {
        let selected = |s: usize| tf!("выбрано: {}", "{} selected", ar: "تم تحديد {}", ja: "{} 個選択", pt: "{} selecionado(s)", zh: "已选择 {} 项", es: "{} seleccionados", de: "{} ausgewählt", fr: "{} élément(s) sélectionné(s)", tr: "{} seçili", tw: "已選取 {} 個項目", uk: "вибрано: {}", s);
        let left = match (sel, bytes) {
            (0, _) => items_text(n),
            (s, 0) => format!("{}  \u{00B7}  {}", items_text(n), selected(s)),
            (s, b) => format!("{}  \u{00B7}  {}  \u{00B7}  {}", items_text(n), selected(s), size_text(b)),
        };
        let left = crate::jobs::status_text().unwrap_or(left); // a copy, packing or unpacking in progress
        let by = [
            t!("Имя", "Name", ar: "الاسم", ja: "名前", pt: "Nome", zh: "名称", es: "Nombre", fr: "Nom", tr: "Ad", tw: "名稱", ko: "이름", uk: "Ім'я"),
            t!("Дата", "Date", ar: "التاريخ", ja: "日付", pt: "Data", zh: "日期", es: "Fecha", de: "Datum", tr: "Tarih", tw: "日期", ko: "날짜", uk: "Дата"),
            t!("Тип", "Type", ar: "النوع", ja: "種類", pt: "Tipo", zh: "类型", es: "Tipo", de: "Typ", tr: "Tür", tw: "類型", ko: "유형", uk: "Тип"),
            t!("Размер", "Size", ar: "الحجم", ja: "サイズ", pt: "Tamanho", zh: "大小", es: "Tamaño", de: "Größe", fr: "Taille", tr: "Boyut", tw: "大小", ko: "크기", uk: "Розмір"),
        ][SORT_COL.load(Relaxed).min(3)];
        let right = format!("{by} {}", if SORT_ASC.load(Relaxed) { "\u{2191}" } else { "\u{2193}" });
        let f = font(12, 400, ui_face()) as HFONT;
        let of = SelectObject(dc, f);
        SetBkMode(dc, TRANSPARENT as i32);
        text(dc, &left, rc(s.left + sc(14), s.top, s.right / 2, s.bottom), pal().dim, DT_LEFT);
        if !drives {
            text(dc, &right, rc(s.right / 2, s.top, s.right - sc(14), s.bottom), pal().dim, DT_RIGHT);
        }
        SelectObject(dc, of);
        DeleteObject(f);
    }
    if let Some(c) = canvas.as_mut() { crate::glassbg::finish(wdc, c, 0, strip.top); }
    EndPaint(h, &ps);
}

pub unsafe fn status_dirty(h: HWND) {
    let mut cr: RECT = std::mem::zeroed();
    GetClientRect(h, &mut cr);
    let strip = rc(0, cr.bottom - sc(STATUS_H), cr.right, cr.bottom);
    InvalidateRect(h, &strip, 0);
    if checks::on() { // the box over the list tells whether all are selected
        let hdr = ST.with(|c| c.try_borrow().map_or(ptr::null_mut(), |st| put(st.list, LVM_GETHEADER, 0, 0) as HWND));
        if !hdr.is_null() { InvalidateRect(hdr, ptr::null(), 0); }
    }
}
