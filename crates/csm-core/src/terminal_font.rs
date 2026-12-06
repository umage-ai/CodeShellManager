//! The terminal font settings (issue #193), as pure rules: what `TerminalFontFamily` asks for and
//! whether the `0` gets a slash (`TerminalSlashedZero`).
//!
//! The family is stored by name; finding it on disk is `csm_services::system_fonts`, and loading
//! and checking the face is the UI's (a worker, never the UI thread).

/// The family of the font built into the app (JetBrains Mono, embedded in `csm-ui`). Naming it
/// in `TerminalFontFamily` means the built-in font, whether or not it is also installed.
pub const BUILTIN_FAMILY: &str = "JetBrains Mono";

/// What the picker shows for the built-in font.
pub const BUILTIN_LABEL: &str = "JetBrains Mono (built-in)";

/// What a `TerminalFontFamily` value asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FamilyChoice {
    /// The built-in font (or a theme's own terminal font, when the theme has one).
    BuiltIn,
    /// An installed family, by name (trimmed; matched case-insensitively).
    Installed(String),
}

/// Reads a `TerminalFontFamily` value. Empty, the built-in's name (or its picker label) and a CSS
/// font list (`'Cascadia Code', Consolas, monospace`: the 0.x app's value, which version 2 never
/// drew with) are the built-in font; anything else is one installed family's name.
pub fn family_choice(value: &str) -> FamilyChoice {
    let v = value.trim();
    if v.is_empty() || is_legacy_list(v) || is_builtin_name(v) { FamilyChoice::BuiltIn } else { FamilyChoice::Installed(v.to_owned()) }
}

/// Whether `name` names the built-in font.
pub fn is_builtin_name(name: &str) -> bool {
    let n = name.trim();
    n.eq_ignore_ascii_case(BUILTIN_FAMILY) || n.eq_ignore_ascii_case(BUILTIN_LABEL)
}

/// A CSS `font-family` list (commas or quotes), as 0.x stored it. A family name has neither.
pub fn is_legacy_list(value: &str) -> bool {
    value.contains(',') || value.contains('\'') || value.contains('"')
}

/// Whether the `0` is drawn with a slash: an explicit `TerminalSlashedZero` wins; without one it
/// follows the font. The built-in font gets the slash (its dotted zero reads as an `8` at terminal
/// sizes); a font the person picked is drawn as designed.
pub fn slashed_zero(explicit: Option<bool>, builtin_face: bool) -> bool {
    explicit.unwrap_or(builtin_face)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_builtin_names_and_css_lists_are_the_builtin_font() {
        for v in [
            "",
            "   ",
            "JetBrains Mono",
            "jetbrains mono",
            " JetBrains Mono (built-in) ",
            "'Cascadia Code', 'Cascadia Mono', Consolas, 'Courier New', monospace",
            "Consolas, monospace",
            "'Fira Code'",
        ] {
            assert_eq!(family_choice(v), FamilyChoice::BuiltIn, "{v:?}");
        }
    }

    #[test]
    fn a_family_name_is_kept_trimmed() {
        assert_eq!(family_choice("  Cascadia Code "), FamilyChoice::Installed("Cascadia Code".into()));
        assert_eq!(family_choice("Consolas"), FamilyChoice::Installed("Consolas".into()));
    }

    #[test]
    fn slashed_zero_follows_the_font_unless_chosen() {
        assert!(slashed_zero(None, true));
        assert!(!slashed_zero(None, false));
        assert!(slashed_zero(Some(true), false));
        assert!(!slashed_zero(Some(false), true));
    }
}
