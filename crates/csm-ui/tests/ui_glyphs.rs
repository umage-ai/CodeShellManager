//! Every character the UI's own text uses is one the bundled UI fonts can draw (Figtree, then
//! egui's fallbacks): a symbol they lack renders as a tofu box. Scans the string and char literals
//! of `src/` (comments and the terminal's own code are not UI text) and checks each non-ASCII
//! character against the fonts `theme::apply` installs.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use csm_ui::theme::{self, ThemeKind};

/// The non-ASCII characters inside string and char literals of `src`, with where each first
/// appears. A rough lexer: line and block comments, strings with escapes, raw strings, char
/// literals (and lifetimes, which are not).
fn literal_chars(src: &str) -> Vec<(char, usize)> {
    let c: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut line = 1;
    let mut i = 0;
    let at = |i: usize| c.get(i).copied().unwrap_or('\0');
    while i < c.len() {
        let ch = c[i];
        if ch == '\n' {
            line += 1;
        }
        if ch == '/' && at(i + 1) == '/' {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch == '/' && at(i + 1) == '*' {
            i += 2;
            while i < c.len() && !(c[i] == '*' && at(i + 1) == '/') {
                if c[i] == '\n' {
                    line += 1;
                }
                i += 1;
            }
            i += 2;
            continue;
        }
        // Raw strings: r"..", r#".."#, br"..".
        if ch == 'r' && (at(i + 1) == '"' || at(i + 1) == '#') && !at(i.wrapping_sub(1)).is_alphanumeric() {
            let mut j = i + 1;
            let mut hashes = 0;
            while at(j) == '#' {
                hashes += 1;
                j += 1;
            }
            if at(j) == '"' {
                j += 1;
                loop {
                    if j >= c.len() {
                        break;
                    }
                    if c[j] == '"' && (0..hashes).all(|k| at(j + 1 + k) == '#') {
                        j += 1 + hashes;
                        break;
                    }
                    if c[j] == '\n' {
                        line += 1;
                    } else if !c[j].is_ascii() {
                        out.push((c[j], line));
                    }
                    j += 1;
                }
                i = j;
                continue;
            }
        }
        if ch == '"' {
            let mut j = i + 1;
            while j < c.len() && c[j] != '"' {
                if c[j] == '\\' {
                    j += 2;
                    continue;
                }
                if c[j] == '\n' {
                    line += 1;
                } else if !c[j].is_ascii() {
                    out.push((c[j], line));
                }
                j += 1;
            }
            i = j + 1;
            continue;
        }
        if ch == '\'' {
            // 'x' or '\..': a char literal; 'a (no closing quote right after) is a lifetime.
            if at(i + 1) == '\\' {
                let mut j = i + 2;
                while j < c.len() && c[j] != '\'' {
                    j += 1;
                }
                i = j + 1;
                continue;
            }
            if at(i + 2) == '\'' {
                if !at(i + 1).is_ascii() {
                    out.push((at(i + 1), line));
                }
                i += 3;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Source that is not UI text: the terminal draws with its own font chain (and its tests hold
/// arbitrary PTY output), and `#[cfg(test)]` blocks hold fixtures. Unit tests start at the
/// first `#[cfg(test)]` by this crate's convention (they sit at the end of a file).
///
/// `i18n.rs` is scanned like any other file: its English table is UI text, and its Chinese table
/// is covered by `cjk_text_has_a_glyph_in_the_bundled_fonts`, which walks the table itself.
fn ui_source(path: &Path, text: &str) -> Option<String> {
    let rel = path.to_string_lossy().replace('\\', "/");
    // The demo's Claude transcripts are terminal output too (drawn by the terminal's font chain).
    if rel.contains("/src/terminal/") || rel.ends_with("/src/demo/transcripts.rs") {
        return None;
    }
    Some(match text.find("#[cfg(test)]") {
        Some(n) => text[..n].to_string(),
        None => text.to_string(),
    })
}

#[test]
fn every_symbol_in_the_ui_text_has_a_glyph_in_the_bundled_fonts() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    theme::apply(&ctx, ThemeKind::Mocha);
    // Fonts set now are in use from the next frame.
    for _ in 0..2 {
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&root, &mut files);
    let mut missing: BTreeMap<char, Vec<String>> = BTreeMap::new();
    let mut checked: BTreeMap<char, usize> = BTreeMap::new();
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap();
        let Some(src) = ui_source(f, &text) else { continue };
        for (ch, line) in literal_chars(&src) {
            *checked.entry(ch).or_default() += 1;
            // Every UI family falls back to the same chain; checking the families directly
            // catches a symbol only the mono chain (or only Figtree) has.
            let ok = [theme::regular(12.0), theme::medium(12.0), theme::semibold(12.0)]
                .iter()
                .all(|font| ctx.fonts_mut(|fonts| fonts.has_glyph(font, ch)));
            if !ok {
                let at = format!("{}:{line}", f.strip_prefix(&root).unwrap().display());
                missing.entry(ch).or_default().push(at);
            }
        }
    }
    if std::env::var("CSM_GLYPHS_LIST").is_ok() {
        for (ch, n) in &checked {
            eprintln!("U+{:04X} {ch} x{n}", u32::from(*ch));
        }
    }
    let report: Vec<String> = missing
        .iter()
        .map(|(ch, at)| format!("U+{:04X} {ch}: {}", u32::from(*ch), at.iter().take(6).cloned().collect::<Vec<_>>().join(", ")))
        .collect();
    assert!(report.is_empty(), "UI text uses symbols the bundled fonts lack (they draw as tofu):\n{}", report.join("\n"));
}

#[test]
fn cjk_text_has_a_glyph_in_the_bundled_fonts() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    theme::apply(&ctx, ThemeKind::Mocha);
    // Fonts set now are in use from the next frame.
    for _ in 0..2 {
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();
    }
    // Every character the `zh-CN` table draws, not a sample of it: Figtree and egui's own fonts
    // have no ideographs, so the Chinese comes from the bundled Noto Sans SC at the end of the
    // chain, and a character it lacks would draw as tofu with nothing else to catch it.
    let families = [theme::regular(12.0), theme::medium(12.0), theme::semibold(12.0), theme::mono(12.0)];
    let mut missing: Vec<String> = Vec::new();
    for (key, value) in csm_ui::i18n::ZH_CN.iter() {
        for ch in value.chars().filter(|ch| !ch.is_ascii()) {
            if !families.iter().all(|font| ctx.fonts_mut(|fonts| fonts.has_glyph(font, ch))) {
                missing.push(format!("U+{:04X} {ch} in `{key}`", u32::from(ch)));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "the UI's Chinese text has no glyph in the bundled fonts (it draws as tofu): {}",
        missing.join(", ")
    );
}

#[test]
fn the_lexer_finds_literals_and_skips_comments() {
    let src = "// ▸ not this\nlet a = \"⎇ yes\"; /* ▾ no */ let b = '●'; fn f<'a>(x: &'a str) {}\nlet r = r#\"→\"#;";
    let got: Vec<char> = literal_chars(src).into_iter().map(|(c, _)| c).collect();
    assert_eq!(got, vec!['⎇', '●', '→']);
}
