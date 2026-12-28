//! What the proxy (winrust_picker.dll, inside the program that asked for a file) and rust-picker.exe say to each other.
//! Both sides send WM_COPYDATA (synchronous, so an event is handled on the program's own UI thread while the picker
//! waits for the answer). COPYDATASTRUCT.dwData is one of the MSG_ kinds, lpData UTF-16 text: lines of tab-separated
//! fields, where a field's backslash, tab and line break are written \\ \t \n.
//!
//! picker -> proxy  HELLO   "<picker hwnd>"            the proxy answers with REQUEST (sent to the picker window)
//! proxy -> picker  REQUEST lines (see the keys below)
//! picker -> proxy  EVENT   "<event> [fields]" + state lines; the reply is the LRESULT: 1 go on, 0 refused (OnFileOk,
//!                          OnFolderChanging), for "overwrite" the FDE_OVERWRITE_RESPONSE + 1. Before replying the
//!                          proxy may send STATE: what the program changed during the event (file name, controls...).
//! picker -> proxy  RESULT  "result\t<path>" lines + state lines
//! picker -> proxy  CANCEL
// Written for WinRust RT (MIT OR Apache-2.0).
#![allow(dead_code)]

pub const MSG_HELLO: usize = 0x5752_5001;
pub const MSG_REQUEST: usize = 0x5752_5002;
pub const MSG_EVENT: usize = 0x5752_5003;
pub const MSG_STATE: usize = 0x5752_5004;
pub const MSG_RESULT: usize = 0x5752_5005;
pub const MSG_CANCEL: usize = 0x5752_5006;
pub const MSG_FALLBACK: usize = 0x5752_5007;

// custom control kinds (IFileDialogCustomize)
pub const CTL_MENU: u32 = 1;
pub const CTL_PUSH: u32 = 2;
pub const CTL_COMBO: u32 = 3;
pub const CTL_RADIO: u32 = 4;
pub const CTL_CHECK: u32 = 5;
pub const CTL_EDIT: u32 = 6;
pub const CTL_SEP: u32 = 7;
pub const CTL_TEXT: u32 = 8;
pub const CTL_OPEN_DROPDOWN: u32 = 9; // EnableOpenDropDown: the OK button gets a menu

// CDCONTROLSTATEF
pub const CDCS_ENABLED: u32 = 1;
pub const CDCS_VISIBLE: u32 = 2;

pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '\t' => o.push_str("\\t"),
            '\n' => o.push_str("\\n"),
            '\r' => {}
            _ => o.push(c),
        }
    }
    o
}

pub fn unesc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            o.push(c);
            continue;
        }
        match it.next() {
            Some('t') => o.push('\t'),
            Some('n') => o.push('\n'),
            Some(x) => o.push(x),
            None => {}
        }
    }
    o
}

/// One line from its fields.
pub fn line(fields: &[&str]) -> String {
    let mut s = fields.iter().map(|f| esc(f)).collect::<Vec<_>>().join("\t");
    s.push('\n');
    s
}

/// The lines of a message, each split into its (unescaped) fields; empty lines skipped.
pub fn parse(text: &str) -> Vec<Vec<String>> {
    text.split('\n').filter(|l| !l.is_empty()).map(|l| l.split('\t').map(unesc).collect()).collect()
}

/// Field `i` of a line as text ("" when missing).
pub fn f(l: &[String], i: usize) -> &str {
    l.get(i).map_or("", |s| s.as_str())
}

/// Field `i` as a number (0 when missing or not one; "0x..." is hex).
pub fn n(l: &[String], i: usize) -> u32 {
    let s = f(l, i);
    match s.strip_prefix("0x") {
        Some(h) => u32::from_str_radix(h, 16).unwrap_or(0),
        None => s.parse().unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() {
        let t = line(&["name", "a\tb\\c\nd"]) + &line(&["x"]);
        let p = parse(&t);
        assert_eq!(p, vec![vec!["name".to_string(), "a\tb\\c\nd".to_string()], vec!["x".to_string()]]);
        assert_eq!(n(&p[0], 5), 0);
        assert_eq!(n(&[String::from("0x10")], 0), 16);
    }
}
