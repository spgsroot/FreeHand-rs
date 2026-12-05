//! The browser's file-type lookup table and stylesheet.
//!
//! The maintainer supplies a JSON manifest with the explicit static literals extracted from the
//! upstream icon package (symbols, file-name and extension tables, colours). This tool never runs
//! JavaScript from that package; it formats the same trusted manifest into the shipped page assets
//! and the Rust table directly.

use std::fmt::Write as _;

use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::Result;

const GENERATOR: &str = "tools/asset-generators";

const RUST_TESTS: &str = r#"#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups_match_the_page_contract() {
        assert_eq!(name("dockerfile"), Some("docker"));
        assert_eq!(extension("rs"), Some("rust"));
        assert_eq!(extension("xls"), Some("table"));
        assert_eq!(extension("heic"), Some("image"));
        assert!(symbol("rust").is_some_and(|svg| svg.contains("M8 .8")));
        assert_eq!(name("not-a-file"), None);
        assert_eq!(extension("not-an-extension"), None);
        assert_eq!(symbol("not-a-token"), None);
    }

    #[test]
    fn every_file_type_token_has_a_symbol_and_a_colour_class() {
        let css = include_str!("../../../src/freehand/web/file-icons.css");
        for (token, _) in SYMBOLS {
            assert!(
                css.contains(&format!(".fi-{token} {{")),
                "missing CSS for {token}"
            );
        }
        for token in NAMES.iter().chain(EXTS.iter()).map(|(_, token)| token) {
            assert!(symbol(token).is_some(), "missing symbol for {token}");
        }
    }
}
"#;

#[derive(Debug, Deserialize)]
pub struct Manifest {
    pub package: String,
    pub version: String,
    #[serde(default = "default_owner")]
    pub owner: String,
    pub license: String,
    #[serde(default)]
    pub symbols: Ordered<String>,
    #[serde(default)]
    pub names: Ordered<String>,
    #[serde(default)]
    pub exts: Ordered<String>,
    #[serde(default)]
    pub colors: Ordered<[String; 2]>,
    #[serde(default = "default_color")]
    pub default_color: [String; 2],
}

fn default_owner() -> String {
    "Pierre".to_owned()
}

fn default_color() -> [String; 2] {
    ["#84848a".to_owned(), "#adadb1".to_owned()]
}

/// A JSON object of `String -> T` that keeps the manifest's order for formatting.
#[derive(Debug, Default)]
pub struct Ordered<T>(pub Vec<(String, T)>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Ordered<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct OrderedVisitor<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for OrderedVisitor<T> {
            type Value = Ordered<T>;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an object whose values are the expected type")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Ordered<T>, A::Error> {
                let mut entries = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, T>()? {
                    entries.push((key, value));
                }
                Ok(Ordered(entries))
            }
        }
        deserializer.deserialize_map(OrderedVisitor(std::marker::PhantomData))
    }
}

/// Render the page assets and the Rust lookup table from one manifest.
pub fn render(manifest: &Manifest) -> Result<(String, String)> {
    validate_color(&manifest.default_color)?;
    for (token, color) in &manifest.colors.0 {
        if !valid_token(token) {
            return Err(format!("invalid colour token {token:?}"));
        }
        validate_color(color)?;
    }

    let mut symbols = manifest.symbols.0.clone();
    set(
        &mut symbols,
        "pdf",
        doc(&[
            PAGE[0],
            PAGE[1],
            "M11 18h2",
            "M12 12v6",
            "M9 13v-.5a.5.5 0 0 1 .5-.5h5a.5.5 0 0 1 .5.5v.5",
        ]),
    );
    set(
        &mut symbols,
        "word",
        doc(&[PAGE[0], PAGE[1], "M10 9H8", "M16 13H8", "M16 17H8"]),
    );
    set(
        &mut symbols,
        "slides",
        doc(&[
            "M2 3h20",
            "M21 3v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V3",
            "m7 21 5-5 5 5",
        ]),
    );

    for (token, _) in &symbols {
        if !valid_token(token) {
            return Err(format!("invalid icon token {token:?}"));
        }
    }
    let mut exts = manifest.exts.0.clone();
    for (extension, token) in EXTENSION_OVERRIDES {
        set(&mut exts, extension, (*token).to_owned());
    }
    let tokens: Vec<&str> = exts
        .iter()
        .map(|(_, token)| token.as_str())
        .chain(manifest.names.0.iter().map(|(_, token)| token.as_str()))
        .collect();
    for token in tokens {
        if !symbols.iter().any(|(name, _)| name == token) {
            return Err(format!("no symbol for the file-type token {token:?}"));
        }
    }

    let mut colors = manifest.colors.0.clone();
    for (token, color) in DOCUMENT_COLORS {
        set_color(&mut colors, token, color);
    }
    for (token, _) in &symbols {
        if !colors.iter().any(|(name, _)| name == token) {
            colors.push((token.clone(), manifest.default_color.clone()));
        }
    }

    Ok((
        render_css(manifest, &colors),
        render_rust(manifest, &symbols, &manifest.names.0, &exts),
    ))
}

fn render_css(manifest: &Manifest, colors: &[(String, [String; 2])]) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "/* File-type icon colours: {}'s palette, from {} {}",
        manifest.owner, manifest.package, manifest.version
    );
    let _ = writeln!(
        out,
        "   ({}). Classes, not style attributes, because the page's Content-Security-Policy allows none.",
        manifest.license
    );
    let _ = writeln!(out, "   Generated with the icons by {GENERATOR}. */");
    for (token, [light, dark]) in colors {
        let _ = writeln!(
            out,
            ".fi-{token} {{ --fi-light: {light}; --fi-dark: {dark}; }}"
        );
    }
    out.push_str("/* drawn filled; the line icons around them (svg.i) would give every shape an outline */\n");
    out.push_str(".file-type[class*=\" fi-\"] { color: var(--fi-light); stroke: none; }\n");
    out.push_str(
        ":root[data-theme=\"dark\"] .file-type[class*=\" fi-\"] { color: var(--fi-dark); }\n",
    );
    out.push_str("@media (prefers-color-scheme: dark) {\n");
    out.push_str("  :root:not([data-theme=\"light\"]) .file-type[class*=\" fi-\"] { color: var(--fi-dark); }\n");
    out.push_str("}\n");
    out
}

fn render_rust(
    manifest: &Manifest,
    symbols: &[(String, String)],
    names: &[(String, String)],
    exts: &[(String, String)],
) -> String {
    let mut out = String::new();
    out.push_str(
        "//! The page's coloured file-type icons, generated by `tools/asset-generators`.\n//!\n",
    );
    out.push_str("//! Regenerate the lookup table and colours together with\n");
    out.push_str(
        "//! `cargo run --release --manifest-path tools/asset-generators/Cargo.toml -- \
         file-icons --manifest <path>`;\n",
    );
    out.push_str("//! the source of the data is the maintainer's ");
    out.push_str(&manifest.package);
    out.push_str(" manifest.\n//!\n");
    out.push_str("//! Data licence: ");
    out.push_str(&manifest.license);
    out.push_str("; the pdf, word and slides marks are from Lucide (ISC).\n");
    out.push_str("//! Full notices are in `src/freehand/web/file-icons.LICENSE`.\n\n");
    out.push_str(&rust_table("SYMBOLS", symbols));
    out.push('\n');
    out.push_str(&rust_table("NAMES", names));
    out.push('\n');
    out.push_str(&rust_table("EXTS", exts));
    out.push_str(concat!(
        "\npub(crate) fn symbol(token: &str) -> Option<&'static str> {\n",
        "    SYMBOLS\n        .iter()\n        .find(|(name, _)| *name == token)\n",
        "        .map(|(_, svg)| *svg)\n}\n\n",
        "pub(crate) fn name(name: &str) -> Option<&'static str> {\n",
        "    NAMES\n        .iter()\n        .find(|(key, _)| *key == name)\n",
        "        .map(|(_, token)| *token)\n}\n\n",
        "pub(crate) fn extension(ext: &str) -> Option<&'static str> {\n",
        "    EXTS.iter()\n        .find(|(key, _)| *key == ext)\n",
        "        .map(|(_, token)| *token)\n}\n\n",
    ));
    out.push_str(RUST_TESTS);
    out
}

fn rust_table(name: &str, entries: &[(String, String)]) -> String {
    let mut entries = entries.to_vec();
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    let rows: Vec<String> = entries
        .iter()
        .map(|(key, value)| rust_row(key, value))
        .collect();
    format!(
        "pub(crate) const {name}: &[(&str, &str)] = &[\n{}\n];\n",
        rows.join("\n")
    )
}

fn rust_row(key: &str, value: &str) -> String {
    let key = json_string(key);
    let characters: Vec<char> = value.chars().collect();
    let pieces: Vec<String> = characters
        .chunks(48)
        .map(|chunk| json_string(&chunk.iter().collect::<String>()))
        .collect();
    let literal = if pieces.len() == 1 && pieces[0].len() <= 100 {
        pieces[0].clone()
    } else {
        format!(
            "concat!(\n{},\n        )",
            pieces
                .iter()
                .map(|piece| format!("            {piece}"))
                .collect::<Vec<_>>()
                .join(",\n")
        )
    };
    if literal.contains('\n') || 4 + key.len() + 2 + literal.len() + 2 > 100 {
        format!("    (\n        {key},\n        {literal},\n    ),")
    } else {
        format!("    ({key}, {literal}),")
    }
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).expect("a string is always serializable")
}

fn doc(lines: &[&str]) -> String {
    let mut out = String::from(
        "<g fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.33\" stroke-linecap=\"round\" \
         stroke-linejoin=\"round\" transform=\"scale(.6667)\">",
    );
    for line in lines {
        out.push_str("<path d=\"");
        out.push_str(line);
        out.push_str("\"/>");
    }
    out.push_str("</g>");
    out
}

const PAGE: [&str; 2] = [
    "M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z",
    "M14 2v5a1 1 0 0 0 1 1h5",
];

const DOCUMENT_COLORS: [(&str, [&str; 2]); 3] = [
    ("pdf", ["#d52c36", "#ff6762"]),
    ("word", ["#1a85d4", "#69b1ff"]),
    ("slides", ["#d47628", "#ffa359"]),
];

const EXTENSION_OVERRIDES: [(&str, &str); 14] = [
    ("pdf", "pdf"),
    ("doc", "word"),
    ("docx", "word"),
    ("odt", "word"),
    ("rtf", "word"),
    ("ppt", "slides"),
    ("pptx", "slides"),
    ("odp", "slides"),
    ("xls", "table"),
    ("ods", "table"),
    ("tsv", "table"),
    ("numbers", "table"),
    ("heic", "image"),
    ("heif", "image"),
];

fn set(entries: &mut Vec<(String, String)>, key: &str, value: String) {
    if let Some((_, current)) = entries.iter_mut().find(|(name, _)| name == key) {
        *current = value;
    } else {
        entries.push((key.to_owned(), value));
    }
}

fn set_color(entries: &mut Vec<(String, [String; 2])>, key: &str, color: [&str; 2]) {
    let color = [color[0].to_owned(), color[1].to_owned()];
    if let Some((_, current)) = entries.iter_mut().find(|(name, _)| name == key) {
        *current = color;
    } else {
        entries.push((key.to_owned(), color));
    }
}

fn valid_token(token: &str) -> bool {
    !token.is_empty()
        && token
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn validate_color(color: &[String; 2]) -> Result<()> {
    for value in color {
        let bytes = value.as_bytes();
        if bytes.len() != 7 || bytes[0] != b'#' || !bytes[1..].iter().all(u8::is_ascii_hexdigit) {
            return Err(format!("invalid CSS colour {value:?}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        serde_json::from_value(serde_json::json!({
            "package": "@pierre/trees",
            "version": "1.0.0",
            "license": "Apache License 2.0",
            "symbols": {
                "rust": concat!(
                    "<path fill=\"currentColor\" d=\"M8 1C2.24 1 1 2.24 1 8s1.24 7 7 7 7-1.24 7-7-1.24-7-7-7",
                    "m3.5 10a.5.5 0 0 1 0 1h-3a.5.5 0 0 1 0-1z\"/>"
                ),
                "text": "<path fill=\"currentColor\" d=\"M2 2h12v12H2z\"/>",
                "table": "<path fill=\"currentColor\" d=\"M2 2h12v3H2z\"/>",
                "image": "<path fill=\"currentColor\" d=\"M1 3h14v10H1z\"/>"
            },
            "names": {"Cargo.toml": "rust", "notes.txt": "text"},
            "exts": {"rs": "rust", "txt": "text"},
            "colors": {"rust": ["#d47628", "#ffa359"]},
            "default_color": ["#84848a", "#adadb1"]
        }))
        .unwrap()
    }

    #[test]
    fn adds_document_icons_overrides_and_default_colours() {
        let (css, rust) = render(&manifest()).unwrap();
        assert!(css.contains(".fi-pdf { --fi-light: #d52c36; --fi-dark: #ff6762; }"));
        assert!(css.contains(".fi-rust { --fi-light: #d47628; --fi-dark: #ffa359; }"));
        assert!(css.contains(".fi-text { --fi-light: #84848a; --fi-dark: #adadb1; }"));
        assert!(css.contains("Generated with the icons by tools/asset-generators."));
        assert!(rust.contains("generated by `tools/asset-generators`"));
        assert!(rust.contains("pub(crate) const SYMBOLS"));
        assert!(rust.contains("\"pdf\""));
        assert!(rust.contains("\"doc\", \"word\""));
        assert!(rust.contains("\"heif\", \"image\""));
    }

    #[test]
    fn missing_symbols_and_bad_colours_are_errors() {
        let mut missing = manifest();
        missing.exts.0.push(("bin".to_owned(), "binary".to_owned()));
        assert!(render(&missing).unwrap_err().contains("no symbol"));
        let mut bad_color = manifest();
        bad_color
            .colors
            .0
            .push(("rust".to_owned(), ["red".to_owned(), "#ffffff".to_owned()]));
        assert!(
            render(&bad_color)
                .unwrap_err()
                .contains("invalid CSS colour")
        );
    }

    #[test]
    fn long_symbols_are_chunked() {
        let (_, rust) = render(&manifest()).unwrap();
        assert!(rust.contains("concat!("));
        assert!(rust.contains("\"Cargo.toml\", \"rust\""));
    }
}
