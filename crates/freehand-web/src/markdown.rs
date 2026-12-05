//! Text into markup, ported from `src/freehand/web/md.js` for the Rust page.
//!
//! The model's Markdown, language-aware code and diffs become HTML here. Everything is escaped
//! before the few tags below are added, so nothing the model or a file writes becomes markup of its
//! own; web links are http(s), and local links are buttons whose paths the server checks. The
//! page's parser is deliberately not CommonMark: a single newline stays a `<br>`, dollar math is
//! parsed here, and partial streamed text must render the same way a finished block does.
//!
//! The functions are pure strings in and strings out, which is the boundary the conversation and
//! preview units share: no DOM, no state and no JavaScript bridge.

use unicode_properties::general_category::{GeneralCategoryGroup, UnicodeGeneralCategory};

use crate::file_icons;
use crate::markdown_data as data;
pub use crate::markdown_math::math_html;

type FailedFavicon<'a> = &'a dyn Fn(&str) -> bool;

pub(crate) fn is_letter(c: char) -> bool {
    c.general_category_group() == GeneralCategoryGroup::Letter
}

pub(crate) fn is_number(c: char) -> bool {
    c.general_category_group() == GeneralCategoryGroup::Number
}

pub(crate) fn js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

pub(crate) fn trim_js(text: &str) -> &str {
    trim_start_js(trim_end_js(text))
}

fn trim_start_js(text: &str) -> &str {
    text.trim_start_matches(js_space)
}

fn trim_end_js(text: &str) -> &str {
    text.trim_end_matches(js_space)
}

fn js_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Escapes the five characters that could become markup, as the page's `esc()` does.
pub fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn tint(kind: &str, text: &str) -> String {
    if kind.is_empty() {
        esc(text)
    } else {
        format!(r#"<span class="t-{kind}">{}</span>"#, esc(text))
    }
}

fn glyph(name: &str, class: &str) -> String {
    let path = data::map(data::GLYPHS, name).expect("the page defines every glyph it draws");
    format!(
        r#"<svg class="{class}" viewBox="0 0 24 24" aria-hidden="true"><path d="{path}"></path></svg>"#
    )
}

fn legacy_kind(ext: &str) -> &'static str {
    match ext {
        "md" | "markdown" => "markdown",
        "txt" | "log" | "csv" | "tsv" | "rst" => "text",
        "json" | "jsonl" => "json",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "heic" => "image",
        "xls" | "xlsx" | "xlsb" | "ods" | "numbers" => "spreadsheet",
        "pdf" => "pdf",
        "zip" | "gz" | "tar" | "7z" | "rar" | "bz2" | "xz" => "archive",
        "js" | "ts" | "jsx" | "tsx" | "py" | "rb" | "rs" | "go" | "sh" | "c" | "h" | "cpp"
        | "java" | "swift" | "css" | "html" | "xml" | "sql" | "yaml" | "yml" | "toml" | "tex"
        | "latex" | "sty" | "cls" | "bib" => "code",
        _ => "file",
    }
}

/// The page's `fileIcon()`: the coloured mark file-icons.js picks, or its broad-kind glyph.
pub(crate) fn file_icon(path: &str) -> String {
    let clean = path.split(['?', '#']).next().unwrap_or("");
    let clean = clean.trim_end_matches(['/', '\\']);
    let name = clean.rsplit(['/', '\\']).next().unwrap_or("");
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    let kind = legacy_kind(&ext);
    let mut token = file_icons::name(&name.to_lowercase()).or_else(|| file_icons::extension(name));
    if token.is_none() {
        let parts: Vec<&str> = name.split('.').collect();
        for index in 1..parts.len() {
            let tail = parts[index..].join(".");
            token = file_icons::extension(&tail)
                .or_else(|| file_icons::extension(&tail.to_lowercase()));
            if token.is_some() {
                break;
            }
        }
    }
    let token = match token {
        Some(token) if file_icons::symbol(token).is_some() => token,
        _ => "default",
    };
    let svg = file_icons::symbol(token).expect("default is a symbol");
    format!(
        r#"<svg class="i file-type type-{kind} fi-{token}" viewBox="0 0 16 16" aria-hidden="true">{svg}</svg>"#
    )
}

const PRIVATE_SUFFIXES: [&str; 17] = [
    "localhost",
    "local",
    "localdomain",
    "home.arpa",
    "arpa",
    "ts.net",
    "alt",
    "corp",
    "example",
    "home",
    "internal",
    "intranet",
    "invalid",
    "lan",
    "onion",
    "private",
    "test",
];

fn public_host(href: &str) -> Option<String> {
    let lower = href.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = match authority.find('@') {
        Some(at) => &authority[at + 1..],
        None => authority,
    };
    let host = match host.strip_prefix('[') {
        Some(inner) => match inner.find(']') {
            Some(end) => &host[..end + 2],
            None => host,
        },
        None => host.split(':').next().unwrap_or(""),
    };
    let host = host.strip_suffix('.').unwrap_or(host).to_owned();
    if !host.contains('.')
        || host.contains(':')
        || host.contains("..")
        || host.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return None;
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
    {
        return None;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let last = labels.last().copied().unwrap_or("");
    let numeric = !last.is_empty()
        && (last.chars().all(|c| c.is_ascii_digit())
            || (last.starts_with("0x") && last[2..].chars().all(|c| c.is_ascii_hexdigit())));
    if numeric {
        return None;
    }
    if PRIVATE_SUFFIXES
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
    {
        return None;
    }
    if labels
        .iter()
        .any(|label| matches!(*label, "corp" | "internal" | "intranet"))
    {
        return None;
    }
    Some(host)
}

fn brand_of(host: &str) -> Option<&'static str> {
    data::BRAND_HOSTS
        .iter()
        .find(|(domain, _)| host == *domain || host.ends_with(&format!(".{domain}")))
        .map(|(_, brand)| *brand)
}

pub(crate) fn favicon_fallback() -> String {
    glyph("globe", "i web-icon")
}

fn web_icon(href: &str, failed: FailedFavicon<'_>) -> String {
    let host = public_host(href);
    if let Some(brand) = host.as_deref().and_then(brand_of) {
        let path = data::map(data::BRAND_PATHS, brand).expect("every brand has a mark");
        return format!(
            concat!(
                r#"<svg class="web-icon brand-{brand}" viewBox="0 0 24 24" aria-hidden="true">"#,
                r#"<path fill="currentColor" d="{path}"></path></svg>"#
            ),
            brand = brand,
            path = path
        );
    }
    let Some(host) = host.filter(|host| !failed(host)) else {
        return favicon_fallback();
    };
    format!(
        concat!(
            r#"<img class="web-icon web-favicon" "#,
            r#"src="https://www.google.com/s2/favicons?domain={host}&amp;sz=32" "#,
            r#"data-host="{host}" alt="" loading="lazy" referrerpolicy="no-referrer" draggable="false">"#
        ),
        host = host
    )
}

fn web_link(href: &str, text: &str, failed: FailedFavicon<'_>) -> String {
    let mut first = String::new();
    let mut rest = text;
    if let Some(rest_start) = rest
        .strip_prefix("https://")
        .or_else(|| rest.strip_prefix("http://"))
    {
        let consumed = text.len() - rest_start.len();
        first.push_str(&text[..consumed]);
        rest = &text[consumed..];
    } else if let Some(after_amp) = rest.strip_prefix('&') {
        let entity_len = after_amp.find(';').filter(|end| {
            after_amp[..*end]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '#')
        });
        if let Some(end) = entity_len {
            first.push_str(&text[..end + 2]);
            rest = &text[end + 2..];
        }
    }
    if first.is_empty()
        && let Some(c) = rest.chars().next()
        && c != '<'
        && c != '&'
        && !matches!(c, '\u{0}'..='\u{3}')
        && !js_space(c)
    {
        first.push(c);
        rest = &rest[c.len_utf8()..];
    }
    format!(
        concat!(
            r#"<a class="web-link" href="{href}" target="_blank" "#,
            r#"rel="noopener noreferrer" title="{href}">"#,
            r#"<span class="web-lead">{}{first}</span>{rest}</a>"#
        ),
        web_icon(href, failed),
        href = href,
        first = first,
        rest = rest
    )
}

// ---------------------------------------------------------------------------------------------------
// Code highlighting
// ---------------------------------------------------------------------------------------------------

fn starts(chars: &[char], at: usize, text: &str) -> bool {
    text.chars()
        .enumerate()
        .all(|(offset, want)| chars.get(at + offset) == Some(&want))
}

fn starts_ci(chars: &[char], at: usize, text: &str) -> bool {
    let mut index = at;
    for want in text.chars() {
        match chars.get(index) {
            Some(got) if got.eq_ignore_ascii_case(&want) => index += 1,
            _ => return false,
        }
    }
    true
}

fn find_text(chars: &[char], from: usize, needle: &str) -> Option<usize> {
    let needle: Vec<char> = needle.chars().collect();
    if needle.is_empty() {
        return Some(from);
    }
    (from..chars.len()).find(|start| {
        needle
            .iter()
            .enumerate()
            .all(|(offset, want)| chars.get(start + offset) == Some(want))
    })
}

fn line_end(chars: &[char], at: usize) -> usize {
    chars[at..]
        .iter()
        .position(|c| *c == '\n')
        .map_or(chars.len(), |offset| at + offset)
}

fn line_comment(chars: &[char], at: usize, marker: &str) -> Option<usize> {
    starts(chars, at, marker).then(|| line_end(chars, at))
}

fn block_comment(chars: &[char], at: usize, open: &str, close: &str) -> Option<usize> {
    if !starts(chars, at, open) {
        return None;
    }
    Some(
        find_text(chars, at + open.chars().count(), close)
            .map_or(chars.len(), |end| end + close.chars().count()),
    )
}

fn simple_string(chars: &[char], at: usize, quote: char, newline: bool) -> Option<usize> {
    if chars.get(at) != Some(&quote) {
        return None;
    }
    let mut index = at + 1;
    while index < chars.len() {
        let c = chars[index];
        if c == '\\' {
            if index + 1 >= chars.len() {
                return None;
            }
            index += 2;
            continue;
        }
        if c == quote {
            return Some(index + 1);
        }
        if c == '\n' && !newline {
            return None;
        }
        index += 1;
    }
    Some(chars.len())
}

fn sql_string(chars: &[char], at: usize) -> Option<usize> {
    let quote = *chars.get(at)?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let mut index = at + 1;
    while index < chars.len() {
        if chars[index] == quote {
            if chars.get(index + 1) == Some(&quote) {
                index += 2;
                continue;
            }
            return Some(index + 1);
        }
        index += 1;
    }
    Some(chars.len())
}

fn python_triple(chars: &[char], at: usize) -> Option<usize> {
    let prefix = |length: usize| -> bool {
        length <= 2
            && (0..length).all(|offset| {
                chars
                    .get(at + offset)
                    .is_some_and(|c| matches!(c.to_ascii_lowercase(), 'r' | 'u' | 'b' | 'f'))
            })
    };
    for length in (0..=2).rev() {
        if length > 0 && !prefix(length) {
            continue;
        }
        let quote = at + length;
        for mark in ["\"\"\"", "'''"] {
            if starts(chars, quote, mark) {
                let body = quote + 3;
                return Some(find_text(chars, body, mark).map_or(chars.len(), |end| end + 3));
            }
        }
    }
    None
}

fn python_prefixed_string(chars: &[char], at: usize) -> Option<usize> {
    let prefix = |length: usize| -> bool {
        (0..length).all(|offset| {
            chars
                .get(at + offset)
                .is_some_and(|c| matches!(c.to_ascii_lowercase(), 'r' | 'u' | 'b' | 'f'))
        })
    };
    for length in (1..=2).rev() {
        if !prefix(length) {
            continue;
        }
        let quote = *chars.get(at + length)?;
        if quote != '"' && quote != '\'' {
            continue;
        }
        if let Some(end) = simple_string(chars, at + length, quote, false) {
            return Some(end);
        }
    }
    None
}

fn toml_triple(chars: &[char], at: usize) -> Option<usize> {
    for mark in ["\"\"\"", "'''"] {
        if starts(chars, at, mark) {
            return Some(find_text(chars, at + 3, mark).map_or(chars.len(), |end| end + 3));
        }
    }
    None
}

fn lua_long(chars: &[char], at: usize) -> Option<usize> {
    starts(chars, at, "[[")
        .then(|| find_text(chars, at + 2, "]]").map_or(chars.len(), |end| end + 2))
}

fn rust_raw(chars: &[char], at: usize) -> Option<usize> {
    if chars.get(at) != Some(&'r') {
        return None;
    }
    let mut quote = at + 1;
    while chars.get(quote) == Some(&'#') {
        quote += 1;
    }
    if chars.get(quote) != Some(&'"') {
        return None;
    }
    let hashes = quote - at - 1;
    let mut index = quote + 1;
    while index < chars.len() {
        if chars[index] == '"' {
            let end = index + 1 + hashes;
            if end <= chars.len() && (index + 1..end).all(|i| chars[i] == '#') {
                return Some(end);
            }
        }
        index += 1;
    }
    None
}

fn shell_variable(chars: &[char], at: usize) -> Option<usize> {
    if chars.get(at) != Some(&'$') {
        return None;
    }
    let next = *chars.get(at + 1)?;
    if next == '{' {
        let end = (at + 2..chars.len()).find(|i| matches!(chars[*i], '}' | '\n'))?;
        return (chars[end] == '}').then_some(end + 1);
    }
    if next == '(' {
        let end = (at + 2..chars.len()).find(|i| matches!(chars[*i], ')' | '\n'))?;
        return (chars[end] == ')').then_some(end + 1);
    }
    let mut index = at + 1;
    while chars
        .get(index)
        .is_some_and(|c| js_word(*c) || matches!(c, '@' | '#' | '?' | '$' | '*' | '!' | '-'))
    {
        index += 1;
    }
    (index > at + 1).then_some(index)
}

fn c_preprocessor(chars: &[char], at: usize) -> Option<usize> {
    if chars.get(at) != Some(&'#') {
        return None;
    }
    let mut index = at + 1;
    while matches!(chars.get(index), Some(' ') | Some('\t')) {
        index += 1;
    }
    let start = index;
    while chars.get(index).is_some_and(|c| c.is_ascii_lowercase()) {
        index += 1;
    }
    (index > start).then_some(index)
}

fn json_key(chars: &[char], at: usize) -> Option<usize> {
    if chars.get(at) != Some(&'"') {
        return None;
    }
    let mut index = at + 1;
    loop {
        let c = *chars.get(index)?;
        if c == '\\' {
            let next = *chars.get(index + 1)?;
            if matches!(next, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                return None;
            }
            index += 2;
        } else if c == '"' {
            index += 1;
            break;
        } else {
            index += 1;
        }
    }
    let mut after = index;
    while chars.get(after).is_some_and(|c| js_space(*c)) {
        after += 1;
    }
    (chars.get(after) == Some(&':')).then_some(index)
}

fn key_before(chars: &[char], at: usize, value: char, extra: &str) -> Option<usize> {
    let mut index = at;
    while chars
        .get(index)
        .is_some_and(|c| js_word(*c) || extra.contains(*c))
    {
        index += 1;
    }
    if index == at {
        return None;
    }
    let mut after = index;
    while chars.get(after).is_some_and(|c| js_space(*c)) {
        after += 1;
    }
    (chars.get(after) == Some(&value)).then_some(index)
}

fn hex_color(chars: &[char], at: usize) -> Option<usize> {
    if chars.get(at) != Some(&'#') {
        return None;
    }
    let mut index = at + 1;
    while chars.get(index).is_some_and(|c| c.is_ascii_hexdigit()) {
        index += 1;
    }
    let length = index - at - 1;
    if (3..=8).contains(&length) && !chars.get(index).is_some_and(|c| js_word(*c)) {
        Some(index)
    } else {
        None
    }
}

fn number(chars: &[char], at: usize) -> Option<usize> {
    if at > 0 && chars.get(at - 1).is_some_and(|c| js_word(*c)) {
        return None;
    }
    let rest = &chars[at..];
    let digits = |from: usize| -> usize {
        let mut end = from;
        while chars.get(end).is_some_and(|c| c.is_ascii_digit()) {
            end += 1;
        }
        end
    };
    let underscores = |from: usize| -> usize {
        let mut end = from;
        while chars
            .get(end)
            .is_some_and(|c| c.is_ascii_digit() || *c == '_')
        {
            end += 1;
        }
        end
    };
    let mut index;
    if starts(rest, 0, "0x") || starts(rest, 0, "0X") {
        index = at + 2;
        let start = index;
        while chars
            .get(index)
            .is_some_and(|c| c.is_ascii_hexdigit() || *c == '_')
        {
            index += 1;
        }
        if index == start {
            return None;
        }
    } else if starts(rest, 0, "0b") || starts(rest, 0, "0B") {
        index = at + 2;
        let start = index;
        while matches!(chars.get(index), Some('0') | Some('1') | Some('_')) {
            index += 1;
        }
        if index == start {
            return None;
        }
    } else if starts(rest, 0, "0o") || starts(rest, 0, "0O") {
        index = at + 2;
        let start = index;
        while matches!(chars.get(index), Some('0'..='7') | Some('_')) {
            index += 1;
        }
        if index == start {
            return None;
        }
    } else {
        if !chars.get(at).is_some_and(|c| c.is_ascii_digit()) {
            return None;
        }
        let integer = underscores(at);
        let mut candidates = Vec::new();
        let mut base = integer;
        if chars.get(base) == Some(&'.') && chars.get(base + 1).is_some_and(|c| c.is_ascii_digit())
        {
            base = underscores(base + 1);
            candidates.push(base);
        }
        if matches!(chars.get(base), Some('e') | Some('E')) {
            let mut exponent = base + 1;
            if matches!(chars.get(exponent), Some('+') | Some('-')) {
                exponent += 1;
            }
            let end = digits(exponent);
            if end > exponent {
                candidates.insert(0, end);
            }
        }
        candidates.push(integer);
        for end in candidates {
            if !chars.get(end).is_some_and(|c| js_word(*c)) {
                return Some(end);
            }
        }
        return None;
    }
    if chars.get(index).is_some_and(|c| js_word(*c)) {
        return None;
    }
    Some(index)
}

fn keyword(lang: &str, word: &str) -> bool {
    data::CODE_KEYWORDS
        .iter()
        .find(|(name, _)| *name == lang)
        .is_some_and(|(_, words)| words.binary_search(&word).is_ok())
}

fn word_token(chars: &[char], at: usize, lang: &str) -> Option<(usize, String)> {
    let first = *chars.get(at)?;
    if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
        return None;
    }
    let mut index = at + 1;
    while chars.get(index).is_some_and(|c| js_word(*c) || *c == '$') {
        index += 1;
    }
    let word: String = chars[at..index].iter().collect();
    let key = if matches!(lang, "sql" | "yaml") {
        word.to_ascii_lowercase()
    } else {
        word.clone()
    };
    if keyword(lang, &key) {
        return Some((index, tint("k", &word)));
    }
    if matches!(lang, "json" | "jsonc" | "yaml" | "toml" | "ini" | "bibtex") {
        return Some((index, esc(&word)));
    }
    let mut after = index;
    while chars.get(after).is_some_and(|c| js_space(*c)) {
        after += 1;
    }
    if chars.get(after) == Some(&'(') {
        return Some((index, tint("f", &word)));
    }
    let mut letters = word.chars();
    let camel = letters.next().is_some_and(|c| c.is_ascii_uppercase())
        && word.chars().any(|c| c.is_ascii_lowercase())
        && word.chars().all(|c| c.is_ascii_alphanumeric());
    if camel {
        return Some((index, tint("t", &word)));
    }
    Some((index, esc(&word)))
}

fn latex_braces(chars: &[char], at: usize, name_end: usize) -> Option<(usize, String)> {
    if chars.get(name_end) != Some(&'{') {
        return None;
    }
    let body_end = (name_end + 1..chars.len()).find(|i| matches!(chars[*i], '{' | '}' | '\n'))?;
    if chars[body_end] != '}' {
        return None;
    }
    let name: String = chars[at..name_end].iter().collect();
    let body: String = chars[name_end + 1..body_end].iter().collect();
    Some((
        body_end + 1,
        tint("k", &name) + &tint("p", "{") + &tint("a", &body) + &tint("p", "}"),
    ))
}

fn latex_token(chars: &[char], at: usize) -> Option<(usize, String)> {
    if chars.get(at) == Some(&'%') {
        return Some((
            line_end(chars, at),
            tint(
                "c",
                &chars[at..line_end(chars, at)].iter().collect::<String>(),
            ),
        ));
    }
    if chars.get(at) == Some(&'\\') {
        let mut name_end = at + 1;
        while chars.get(name_end).is_some_and(|c| c.is_ascii_alphabetic()) {
            name_end += 1;
        }
        let name: String = chars[at + 1..name_end].iter().collect();
        let cited = matches!(
            name.as_str(),
            "label" | "ref" | "eqref" | "pageref" | "autoref" | "begin" | "end"
        ) || name.starts_with("cite");
        if cited && let Some(result) = latex_braces(chars, at, name_end) {
            return Some(result);
        }
        let mut end = at + 1;
        if chars
            .get(end)
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == '@')
        {
            while chars
                .get(end)
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == '@')
            {
                end += 1;
            }
            if chars.get(end) == Some(&'*') {
                end += 1;
            }
        } else if chars.get(end).is_some_and(|c| *c != '\n') {
            end += 1;
        } else {
            return None;
        }
        let text: String = chars[at..end].iter().collect();
        return Some((end, tint("k", &text)));
    }
    if chars.get(at) == Some(&'$') {
        let end = if chars.get(at + 1) == Some(&'$') {
            at + 2
        } else {
            at + 1
        };
        let text: String = chars[at..end].iter().collect();
        return Some((end, tint("p", &text)));
    }
    if chars.get(at).is_some_and(|c| "{}[]_^&~".contains(*c)) {
        return Some((at + 1, tint("p", &chars[at].to_string())));
    }
    let start = at;
    let mut end = at;
    while chars.get(end).is_some_and(|c| !"\\%${}[]_^&~".contains(*c)) {
        end += 1;
    }
    (end > start).then(|| (end, esc(&chars[start..end].iter().collect::<String>())))
}

fn bibtex_token(chars: &[char], at: usize) -> Option<(usize, String)> {
    if chars.get(at) == Some(&'%') {
        return Some((
            line_end(chars, at),
            tint(
                "c",
                &chars[at..line_end(chars, at)].iter().collect::<String>(),
            ),
        ));
    }
    if chars.get(at) == Some(&'@') {
        let mut end = at + 1;
        while chars.get(end).is_some_and(|c| c.is_ascii_alphabetic()) {
            end += 1;
        }
        if end > at + 1 {
            return Some((end, tint("k", &chars[at..end].iter().collect::<String>())));
        }
    }
    if let Some(end) = key_before(chars, at, '=', "-") {
        return Some((end, tint("a", &chars[at..end].iter().collect::<String>())));
    }
    if let Some(end) =
        simple_string(chars, at, '"', false).or_else(|| simple_string(chars, at, '\'', false))
    {
        return Some((end, tint("s", &chars[at..end].iter().collect::<String>())));
    }
    if chars.get(at).is_some_and(|c| "{}=,".contains(*c)) {
        return Some((at + 1, tint("p", &chars[at].to_string())));
    }
    None
}

fn markup_token(chars: &[char], at: usize) -> Option<(usize, String)> {
    if let Some(end) = block_comment(chars, at, "<!--", "-->") {
        return Some((end, tint("c", &chars[at..end].iter().collect::<String>())));
    }
    if chars.get(at) == Some(&'<') {
        if starts_ci(chars, at, "<!DOCTYPE") {
            let end = (at + 9..chars.len())
                .find(|i| chars[*i] == '>')
                .map(|end| end + 1);
            if let Some(end) = end {
                return Some((end, tint("k", &chars[at..end].iter().collect::<String>())));
            }
        }
        let mut index = at + 1;
        if chars.get(index) == Some(&'/') {
            index += 1;
        }
        let start = index;
        while chars
            .get(index)
            .is_some_and(|c| js_word(*c) || matches!(c, ':' | '.' | '-'))
        {
            index += 1;
        }
        if index > start {
            return Some((
                index,
                tint("k", &chars[at..index].iter().collect::<String>()),
            ));
        }
    }
    if let Some(end) = key_before(chars, at, '=', ":.-") {
        return Some((end, tint("a", &chars[at..end].iter().collect::<String>())));
    }
    if let Some(end) =
        simple_string(chars, at, '"', false).or_else(|| simple_string(chars, at, '\'', false))
    {
        return Some((end, tint("s", &chars[at..end].iter().collect::<String>())));
    }
    if chars.get(at) == Some(&'&') {
        let mut index = at + 1;
        let digits;
        if chars.get(index) == Some(&'#') {
            index += 1;
            if matches!(chars.get(index), Some('x') | Some('X')) {
                index += 1;
                let start = index;
                while chars.get(index).is_some_and(|c| c.is_ascii_hexdigit()) {
                    index += 1;
                }
                digits = index > start;
            } else {
                let start = index;
                while chars.get(index).is_some_and(|c| c.is_ascii_digit()) {
                    index += 1;
                }
                digits = index > start;
            }
        } else {
            let start = index;
            while chars.get(index).is_some_and(|c| c.is_ascii_alphabetic()) {
                index += 1;
            }
            digits = index > start;
        }
        if digits && chars.get(index) == Some(&';') {
            return Some((
                index + 1,
                tint("n", &chars[at..index + 1].iter().collect::<String>()),
            ));
        }
    }
    if chars.get(at) == Some(&'>') {
        return Some((at + 1, tint("p", ">")));
    }
    if starts(chars, at, "/>") {
        return Some((at + 2, tint("p", "/>")));
    }
    let start = at;
    let mut end = at;
    while chars
        .get(end)
        .is_some_and(|c| !matches!(c, '<' | '&' | '>' | '"' | '\'') && !js_space(*c))
    {
        end += 1;
    }
    (end > start).then(|| (end, esc(&chars[start..end].iter().collect::<String>())))
}

fn generic_token(chars: &[char], at: usize, lang: &str) -> Option<(usize, String)> {
    let comment = match lang {
        "python" | "bash" | "ruby" | "r" | "yaml" | "toml" | "ini" | "make" | "dockerfile" => {
            line_comment(chars, at, "#")
        }
        "sql" => line_comment(chars, at, "--").or_else(|| block_comment(chars, at, "/*", "*/")),
        "lua" => block_comment(chars, at, "--[[", "]]").or_else(|| line_comment(chars, at, "--")),
        "json" => None,
        "css" => block_comment(chars, at, "/*", "*/"),
        _ => line_comment(chars, at, "//").or_else(|| block_comment(chars, at, "/*", "*/")),
    };
    if let Some(end) = comment {
        return Some((end, tint("c", &chars[at..end].iter().collect::<String>())));
    }
    if lang == "python" {
        if let Some(end) = python_triple(chars, at) {
            return Some((end, tint("s", &chars[at..end].iter().collect::<String>())));
        }
        if let Some(end) = python_prefixed_string(chars, at) {
            return Some((end, tint("s", &chars[at..end].iter().collect::<String>())));
        }
        if chars.get(at) == Some(&'@') {
            let mut end = at + 1;
            while chars.get(end).is_some_and(|c| js_word(*c) || *c == '.') {
                end += 1;
            }
            if end > at + 1 {
                return Some((end, tint("a", &chars[at..end].iter().collect::<String>())));
            }
        }
    }
    if matches!(lang, "javascript" | "typescript" | "bash" | "go")
        && let Some(end) = simple_string(chars, at, '`', true)
    {
        return Some((end, tint("s", &chars[at..end].iter().collect::<String>())));
    }
    if lang == "toml"
        && let Some(end) = toml_triple(chars, at)
    {
        return Some((end, tint("s", &chars[at..end].iter().collect::<String>())));
    }
    if lang == "lua"
        && let Some(end) = lua_long(chars, at)
    {
        return Some((end, tint("s", &chars[at..end].iter().collect::<String>())));
    }
    if lang == "rust"
        && let Some(end) = rust_raw(chars, at)
    {
        return Some((end, tint("s", &chars[at..end].iter().collect::<String>())));
    }
    if matches!(lang, "bash" | "php" | "make")
        && let Some(end) = shell_variable(chars, at)
    {
        return Some((end, tint("a", &chars[at..end].iter().collect::<String>())));
    }
    if matches!(lang, "c" | "cpp")
        && let Some(end) = c_preprocessor(chars, at)
    {
        return Some((end, tint("k", &chars[at..end].iter().collect::<String>())));
    }
    if matches!(lang, "json" | "jsonc")
        && let Some(end) = json_key(chars, at)
    {
        return Some((end, tint("a", &chars[at..end].iter().collect::<String>())));
    }
    if matches!(lang, "yaml" | "toml" | "ini") {
        if let Some(end) =
            key_before(chars, at, ':', ".-").or_else(|| key_before(chars, at, '=', ".-"))
        {
            return Some((end, tint("a", &chars[at..end].iter().collect::<String>())));
        }
        if lang == "yaml" {
            if chars.get(at).is_some_and(|c| matches!(c, '&' | '*' | '!')) {
                let mut end = at + 1;
                while chars
                    .get(end)
                    .is_some_and(|c| js_word(*c) || matches!(c, '.' | '-'))
                {
                    end += 1;
                }
                if end > at + 1 {
                    return Some((end, tint("a", &chars[at..end].iter().collect::<String>())));
                }
            }
        } else if chars.get(at) == Some(&'[') {
            let end = (at + 1..chars.len()).find(|i| matches!(chars[*i], ']' | '\n'));
            if let Some(end) = end
                && chars[end] == ']'
                && end > at + 1
            {
                return Some((
                    end + 1,
                    tint("a", &chars[at..end + 1].iter().collect::<String>()),
                ));
            }
        }
    }
    if lang == "css" {
        if starts(chars, at, "--") {
            let mut end = at + 2;
            while chars.get(end).is_some_and(|c| js_word(*c) || *c == '-') {
                end += 1;
            }
            if end > at + 2 {
                return Some((end, tint("a", &chars[at..end].iter().collect::<String>())));
            }
        }
        if let Some(end) = key_before(chars, at, ':', "-") {
            return Some((end, tint("a", &chars[at..end].iter().collect::<String>())));
        }
        if let Some(end) = hex_color(chars, at) {
            return Some((end, tint("n", &chars[at..end].iter().collect::<String>())));
        }
        if chars.get(at) == Some(&'@') {
            let mut end = at + 1;
            while chars.get(end).is_some_and(|c| js_word(*c) || *c == '-') {
                end += 1;
            }
            if end > at + 1 {
                return Some((end, tint("k", &chars[at..end].iter().collect::<String>())));
            }
        }
        if starts_ci(chars, at, "!important") && !chars.get(at + 10).is_some_and(|c| js_word(*c)) {
            return Some((
                at + 10,
                tint("k", &chars[at..at + 10].iter().collect::<String>()),
            ));
        }
        if chars.get(at).is_some_and(|c| matches!(c, '.' | '#')) {
            let mut end = at + 1;
            if chars
                .get(end)
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == '_')
            {
                end += 1;
                while chars.get(end).is_some_and(|c| js_word(*c) || *c == '-') {
                    end += 1;
                }
                return Some((end, tint("f", &chars[at..end].iter().collect::<String>())));
            }
        }
    }
    let string = if lang == "sql" {
        sql_string(chars, at)
    } else {
        simple_string(chars, at, '"', false).or_else(|| simple_string(chars, at, '\'', false))
    };
    if let Some(end) = string {
        return Some((end, tint("s", &chars[at..end].iter().collect::<String>())));
    }
    if lang != "latex" && lang != "markup" {
        if let Some(end) = number(chars, at) {
            return Some((end, tint("n", &chars[at..end].iter().collect::<String>())));
        }
        if let Some((end, html)) = word_token(chars, at, lang) {
            return Some((end, html));
        }
    }
    None
}

fn token_at(chars: &[char], at: usize, lang: &str) -> Option<(usize, String)> {
    match lang {
        "latex" => latex_token(chars, at),
        "bibtex" => bibtex_token(chars, at)
            .or_else(|| {
                number(chars, at)
                    .map(|end| (end, tint("n", &chars[at..end].iter().collect::<String>())))
            })
            .or_else(|| word_token(chars, at, lang)),
        "markup" => markup_token(chars, at),
        _ => generic_token(chars, at, lang),
    }
}

/// The page's `highlight()`: colour tokens from ordered language rules; every character survives.
pub fn highlight(code: &str, lang: &str) -> String {
    let lower = lang.to_lowercase();
    let alias = data::map(data::CODE_ALIASES, &lower);
    let lang = alias.unwrap_or(lower.as_str());
    let known = data::CODE_KEYWORDS.iter().any(|(name, _)| *name == lang)
        || matches!(lang, "latex" | "bibtex" | "markup");
    if code.encode_utf16().count() > 60000 || !known {
        return esc(code);
    }
    let chars: Vec<char> = code.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        match token_at(&chars, at, lang) {
            Some((end, html)) => {
                out.push_str(&html);
                at = end;
            }
            None => {
                out.push_str(&esc(&chars[at].to_string()));
                at += 1;
            }
        }
    }
    out
}

/// The page's `codeBlock()`, including the wrap and copy controls the page handles.
pub fn code_block(code: &str, lang: &str) -> String {
    format!(
        concat!(
            r#"<div class="code"><div class="code-bar"><span>{}</span>"#,
            r#"<span class="code-tools"><button type="button" data-wrap title="Wrap lines" "#,
            r#"aria-label="Wrap lines" aria-pressed="false">{}</button>"#,
            r#"<button type="button" data-copy title="Copy code" aria-label="Copy code">"#,
            r#"{}</button></span></div><pre><code>{}</code></pre></div>"#
        ),
        esc(lang),
        glyph("wrap", "i"),
        glyph("copy", "i"),
        highlight(code, lang)
    )
}

// ---------------------------------------------------------------------------------------------------
// Inline markdown
// ---------------------------------------------------------------------------------------------------

fn slot(unit: char, index: usize) -> String {
    format!("{unit}{index}{unit}")
}

fn replace_code(source: &str, codes: &mut Vec<String>) -> String {
    let mut out = String::new();
    let mut at = 0;
    while at < source.len() {
        let c = source[at..].chars().next().expect("index is a boundary");
        if c == '`'
            && let Some(offset) = source[at + 1..].find('`')
        {
            let close = at + 1 + offset;
            if close > at + 1 && !source[at + 1..close].contains('\n') {
                codes.push(esc(&source[at + 1..close]));
                out.push_str(&slot('\u{0}', codes.len() - 1));
                at = close + 1;
                continue;
            }
        }
        out.push(c);
        at += c.len_utf8();
    }
    out
}

struct MathHit<'a> {
    end: usize,
    body: &'a str,
    display: bool,
    keep: bool,
}

fn match_inline_math(source: &str, at: usize) -> Option<MathHit<'_>> {
    let previous = source[..at].chars().next_back();
    let rest = &source[at..];
    if rest.starts_with("\\(") && previous != Some('\\') {
        if let Some(close) = source[at + 2..].find("\\)") {
            let close = at + 2 + close;
            if close > at + 2 {
                return Some(MathHit {
                    end: close + 2,
                    body: &source[at + 2..close],
                    display: false,
                    keep: false,
                });
            }
        }
        return None;
    }
    if rest.starts_with("\\[") && previous != Some('\\') {
        if let Some(close) = source[at + 2..].find("\\]") {
            let close = at + 2 + close;
            if close > at + 2 {
                return Some(MathHit {
                    end: close + 2,
                    body: &source[at + 2..close],
                    display: true,
                    keep: false,
                });
            }
        }
        return None;
    }
    if rest.starts_with("$$") && previous != Some('\\') {
        let mut search = at + 2;
        while let Some(offset) = source[search..].find("$$") {
            let close = search + offset;
            if close > at + 2 && !source[..close].ends_with('\\') {
                return Some(MathHit {
                    end: close + 2,
                    body: &source[at + 2..close],
                    display: true,
                    keep: false,
                });
            }
            search = close + 1;
        }
        return None;
    }
    if rest.starts_with('$') {
        if matches!(previous, Some('\\') | Some('$')) || previous.is_some_and(js_word) {
            return None;
        }
        let body_start = at + 1;
        let next = source[body_start..].chars().next()?;
        if js_space(next) {
            return None;
        }
        let mut index = body_start;
        while index < source.len() {
            let c = source[index..].chars().next().expect("boundary");
            if c == '\\' && source[index + 1..].starts_with('$') {
                index += 2;
                continue;
            }
            if c == '$' {
                if index == body_start || source[..index].chars().next_back().is_some_and(js_space)
                {
                    return None;
                }
                if source[..index].ends_with('\\') {
                    return None;
                }
                let after = source[index + 1..].chars().next();
                if after.is_some_and(|c| js_word(c) || matches!(c, '$' | '(' | '{')) {
                    return None;
                }
                let body = &source[body_start..index];
                return Some(MathHit {
                    end: index + 1,
                    body,
                    display: false,
                    keep: !looks_like_math(body),
                });
            }
            if c == '\n' {
                return None;
            }
            index += c.len_utf8();
        }
    }
    None
}

fn replace_math(source: &str, maths: &mut Vec<String>) -> String {
    let mut out = String::new();
    let mut at = 0;
    while at < source.len() {
        if let Some(hit) = match_inline_math(source, at) {
            if hit.keep {
                out.push_str(&source[at..hit.end]);
            } else {
                maths.push(math_html(hit.body, hit.display, false));
                out.push_str(&slot('\u{2}', maths.len() - 1));
            }
            at = hit.end;
            continue;
        }
        let c = source[at..].chars().next().expect("boundary");
        out.push(c);
        at += c.len_utf8();
    }
    out
}

fn looks_like_math(text: &str) -> bool {
    let trimmed = trim_js(text);
    let plain_number = {
        let mut chars = trimmed.chars();
        let mut digits = 0;
        let mut decimal = false;
        let mut ok = true;
        for c in chars.by_ref() {
            if c.is_ascii_digit() {
                digits += 1;
            } else if (c == '.' || c == ',') && !decimal {
                decimal = true;
            } else {
                ok = false;
                break;
            }
        }
        ok && digits > 0
    };
    let letters_and_primes = {
        let mut chars = text.chars().peekable();
        let mut letters = 0;
        while chars.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
            chars.next();
            letters += 1;
        }
        letters > 0 && letters <= 2 && chars.all(|c| c == '\'')
    };
    let arithmetic = {
        let chars: Vec<char> = text.chars().collect();
        let mut index = 0;
        if chars.get(index).is_some_and(|c| c.is_ascii_alphabetic()) {
            index += 1;
            if chars.get(index).is_some_and(|c| js_word(*c)) {
                index += 1;
            }
            while chars.get(index).is_some_and(|c| js_space(*c)) {
                index += 1;
            }
            if chars
                .get(index)
                .is_some_and(|c| matches!(c, '-' | '*' | '/'))
            {
                index += 1;
                while chars.get(index).is_some_and(|c| js_space(*c)) {
                    index += 1;
                }
                chars.get(index).is_some_and(|c| js_word(*c))
            } else {
                false
            }
        } else {
            false
        }
    };
    let special = text
        .chars()
        .any(|c| "\\^_=+<>{}|".contains(c) || c.is_ascii_digit());
    let single_letter =
        text.chars().count() == 1 && text.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
    ((special || letters_and_primes || arithmetic) && !plain_number) || single_letter
}

fn replace_images(source: &str, links: &mut Vec<String>, failed: FailedFavicon<'_>) -> String {
    let mut out = String::new();
    let mut at = 0;
    while at < source.len() {
        if source[at..].starts_with("![") {
            let label_start = at + 2;
            let label_end = source[label_start..]
                .find(['\n', ']'])
                .filter(|offset| source.as_bytes()[label_start + offset] == b']')
                .map(|offset| label_start + offset);
            if let Some(label_end) = label_end {
                let after = label_end;
                if source[after..].starts_with("](") {
                    let src_start = after + 2;
                    let mut src_end = src_start;
                    while src_end < source.len() {
                        let c = source[src_end..].chars().next().expect("boundary");
                        if js_space(c) || c == ')' {
                            break;
                        }
                        src_end += c.len_utf8();
                    }
                    if src_end > src_start && source[src_end..].starts_with(')') {
                        let alt = &source[label_start..label_end];
                        let src = &source[src_start..src_end];
                        let html = if src.starts_with("http://") || src.starts_with("https://") {
                            web_link(src, if alt.is_empty() { src } else { alt }, failed)
                        } else {
                            format!(r#"<img class="md-img" alt="{alt}" data-path="{src}">"#)
                        };
                        links.push(html);
                        out.push_str(&slot('\u{1}', links.len() - 1));
                        at = src_end + 1;
                        continue;
                    }
                }
            }
        }
        let c = source[at..].chars().next().expect("boundary");
        out.push(c);
        at += c.len_utf8();
    }
    out
}

fn has_scheme(href: &str) -> bool {
    if let Some(first) = href.chars().next()
        && first.is_ascii_alphabetic()
    {
        let mut index = 1;
        while href
            .chars()
            .nth(index)
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        {
            index += 1;
        }
        if href.chars().nth(index) == Some(':') {
            return true;
        }
    }
    href.starts_with('?')
        || href.starts_with('#')
        || href.starts_with("//")
        || href.starts_with('\\')
}

fn file_url(href: &str) -> bool {
    href.get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file://"))
}

fn windows_path(href: &str) -> bool {
    let mut chars = href.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
        && chars.next() == Some(':')
        && matches!(chars.next(), Some('/') | Some('\\'))
}

fn replace_links(source: &str, links: &mut Vec<String>, failed: FailedFavicon<'_>) -> String {
    let mut out = String::new();
    let mut at = 0;
    while at < source.len() {
        if source[at..].starts_with('[') {
            let label_start = at + 1;
            let label_end = source[label_start..]
                .find(['\n', ']'])
                .filter(|offset| source.as_bytes()[label_start + offset] == b']')
                .filter(|offset| *offset > 0)
                .map(|offset| label_start + offset);
            if let Some(label_end) = label_end {
                let mut pos = label_end;
                if source[pos..].starts_with("](") {
                    pos += 2;
                    while matches!(source[pos..].chars().next(), Some(' ') | Some('\t')) {
                        pos += 1;
                    }
                    let mut raw = "";
                    let mut parsed = false;
                    let mut whole_end = pos;
                    if source[pos..].starts_with("&lt;") {
                        if let Some(offset) = source[pos + 4..].find("&gt;") {
                            let close = pos + 4 + offset;
                            if !source[pos + 4..close].contains('\n') {
                                raw = &source[pos + 4..close];
                                whole_end = close + 4;
                                parsed = true;
                            }
                        }
                    } else {
                        let start = pos;
                        let mut units = 0;
                        while pos < source.len() {
                            let c = source[pos..].chars().next().expect("boundary");
                            if c == '(' {
                                let mut end = pos + 1;
                                while end < source.len() {
                                    let inner = source[end..].chars().next().expect("boundary");
                                    if js_space(inner) || inner == '(' || inner == ')' {
                                        break;
                                    }
                                    end += inner.len_utf8();
                                }
                                if source[end..].starts_with(')') {
                                    pos = end + 1;
                                    units += 1;
                                    continue;
                                }
                                break;
                            }
                            if js_space(c) || c == ')' || matches!(c, '\u{0}'..='\u{3}') {
                                break;
                            }
                            pos += c.len_utf8();
                            units += 1;
                        }
                        if units > 0 {
                            raw = &source[start..pos];
                            whole_end = pos;
                            parsed = true;
                        }
                    }
                    if parsed {
                        pos = whole_end;
                        let title_at = pos;
                        let mut after = pos;
                        let mut matched_title = false;
                        let mut skipped = 0;
                        while source[after..].chars().next().is_some_and(js_space) {
                            let c = source[after..].chars().next().expect("boundary");
                            after += c.len_utf8();
                            skipped += 1;
                        }
                        if skipped > 0
                            && source[after..].starts_with("&quot;")
                            && let Some(offset) = source[after + 6..].find("&quot;")
                        {
                            let close = after + 6 + offset;
                            if !source[after + 6..close].contains('\n') {
                                after = close + 6;
                                matched_title = true;
                            }
                        }
                        if !matched_title {
                            after = title_at;
                        }
                        while matches!(source[after..].chars().next(), Some(' ') | Some('\t')) {
                            after += 1;
                        }
                        if source[after..].starts_with(')') {
                            whole_end = after + 1;
                            let text = &source[label_start..label_end];
                            let href = raw;
                            if href.is_empty()
                                || href.chars().any(|c| matches!(c, '\u{0}'..='\u{3}'))
                            {
                                out.push_str(&source[at..whole_end]);
                            } else if href.to_ascii_lowercase().starts_with("http://")
                                || href.to_ascii_lowercase().starts_with("https://")
                            {
                                links.push(web_link(href, text, failed));
                                out.push_str(&slot('\u{1}', links.len() - 1));
                            } else if has_scheme(href) && !file_url(href) && !windows_path(href) {
                                out.push_str(&source[at..whole_end]);
                            } else {
                                links.push(format!(
                                    concat!(
                                        r#"<span class="file-link"><button type="button" class="file-open" "#,
                                        r#"data-file="{href}" title="Preview {href}">{}{text}</button>"#,
                                        r#"<button type="button" class="file-more" data-file="{href}" "#,
                                        r#"aria-label="File actions: {href}" title="File actions" "#,
                                        r#"aria-haspopup="menu">⋯</button></span>"#
                                    ),
                                    file_icon(href),
                                    href = href,
                                    text = text
                                ));
                                out.push_str(&slot('\u{1}', links.len() - 1));
                            }
                            at = whole_end;
                            continue;
                        }
                    }
                }
            }
        }
        let c = source[at..].chars().next().expect("boundary");
        out.push(c);
        at += c.len_utf8();
    }
    out
}

fn replace_autolinks(source: &str, links: &mut Vec<String>, failed: FailedFavicon<'_>) -> String {
    let mut out = String::new();
    let mut at = 0;
    while at < source.len() {
        if source[at..].starts_with("&lt;") {
            let inner = at + 4;
            let scheme = if source[inner..]
                .get(..7)
                .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
            {
                7
            } else if source[inner..]
                .get(..8)
                .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
            {
                8
            } else {
                0
            };
            if scheme > 0 {
                let mut end = inner + scheme;
                let mut ok = false;
                while end < source.len() {
                    if source[end..].starts_with("&lt;") || source[end..].starts_with("&gt;") {
                        ok = true;
                        break;
                    }
                    let c = source[end..].chars().next().expect("boundary");
                    if js_space(c) || matches!(c, '\u{0}'..='\u{3}') {
                        ok = true;
                        break;
                    }
                    end += c.len_utf8();
                }
                if ok && end > inner + scheme && source[end..].starts_with("&gt;") {
                    let href = &source[inner..end];
                    links.push(web_link(href, href, failed));
                    out.push_str(&slot('\u{1}', links.len() - 1));
                    at = end + 4;
                    continue;
                }
            }
        }
        let c = source[at..].chars().next().expect("boundary");
        out.push(c);
        at += c.len_utf8();
    }
    out
}

fn ends_entity(href: &str) -> bool {
    ["&amp;", "&lt;", "&gt;", "&quot;", "&#39;"]
        .iter()
        .any(|entity| href.ends_with(entity))
}

fn bare_web_links(source: &str, links: &mut Vec<String>, failed: FailedFavicon<'_>) -> String {
    let mut out = String::new();
    let mut at = 0;
    while at < source.len() {
        let candidate = source[at..]
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
            || source[at..]
                .get(..8)
                .is_some_and(|s| s.eq_ignore_ascii_case("https://"));
        let previous = source[..at].chars().next_back();
        if candidate
            && !previous.is_some_and(|c| js_word(c) || matches!(c, '/' | '@' | '.' | '+' | '-'))
        {
            let scheme = if source[at..]
                .get(..7)
                .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
            {
                7
            } else {
                8
            };
            let mut end = at + scheme;
            while end < source.len() {
                if ["&lt;", "&gt;", "&quot;", "&#39;"]
                    .iter()
                    .any(|entity| source[end..].starts_with(entity))
                {
                    break;
                }
                let c = source[end..].chars().next().expect("boundary");
                if js_space(c)
                    || matches!(c, '<' | '>')
                    || matches!(c, '\u{0}'..='\u{3}')
                    || "，。！？；：、“”‘’（）【】《》".contains(c)
                {
                    break;
                }
                end += c.len_utf8();
            }
            if end > at + scheme {
                let mut href = &source[at..end];
                while let Some(last) = href.chars().next_back() {
                    let open = match last {
                        ')' => Some('('),
                        ']' => Some('['),
                        '}' => Some('{'),
                        _ => None,
                    };
                    if let Some(open) = open {
                        if href.matches(last).count() <= href.matches(open).count() {
                            break;
                        }
                    } else if !matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '*' | '~')
                        || ends_entity(href)
                    {
                        break;
                    }
                    href = &href[..href.len() - last.len_utf8()];
                }
                let lowered = href.to_ascii_lowercase();
                if (lowered.starts_with("http://") || lowered.starts_with("https://"))
                    && href.len() > lowered.find("://").unwrap_or(0) + 3
                {
                    links.push(web_link(href, href, failed));
                    out.push_str(&slot('\u{1}', links.len() - 1));
                    out.push_str(&source[at + href.len()..end]);
                } else {
                    out.push_str(&source[at..end]);
                }
                at = end;
                continue;
            }
        }
        let c = source[at..].chars().next().expect("boundary");
        out.push(c);
        at += c.len_utf8();
    }
    out
}

fn replace_marked(
    source: &str,
    marker: &str,
    open: &str,
    close: &str,
    prefix: fn(&str, usize) -> Option<usize>,
    content_ok: fn(char, bool, bool) -> bool,
    next_ok: fn(char) -> bool,
) -> String {
    let mut out = String::new();
    let mut last = 0;
    let mut at = 0;
    while at + marker.len() <= source.len() {
        if source[at..].starts_with(marker) && prefix(source, at).is_some() {
            let content_start = at + marker.len();
            let mut end = content_start;
            let mut first = true;
            while end < source.len() {
                let c = source[end..].chars().next().expect("boundary");
                if !content_ok(c, first, false) {
                    break;
                }
                first = false;
                end += c.len_utf8();
            }
            if end > content_start && source[end..].starts_with(marker) {
                let after = end + marker.len();
                let next = source[after..].chars().next();
                if next.is_none_or(next_ok) {
                    out.push_str(&source[last..at]);
                    out.push_str(open);
                    out.push_str(&source[content_start..end]);
                    out.push_str(close);
                    last = after;
                    at = after;
                    continue;
                }
            }
        }
        at += source[at..].chars().next().expect("boundary").len_utf8();
    }
    out.push_str(&source[last..]);
    out
}

fn star_prefix(source: &str, at: usize) -> Option<usize> {
    match source[..at].chars().next_back() {
        None => Some(at),
        Some(c) if c != '*' && !js_word(c) => Some(at - c.len_utf8()),
        _ => None,
    }
}

fn underscore_prefix(source: &str, at: usize) -> Option<usize> {
    match source[..at].chars().next_back() {
        None => Some(at),
        Some(c) if c != '_' && !js_word(c) => Some(at - c.len_utf8()),
        _ => None,
    }
}

fn star_content(c: char, first: bool, _: bool) -> bool {
    if c == '*' || c == '\n' {
        return false;
    }
    !(first && js_space(c))
}

fn plain_content(c: char, _: bool, _: bool) -> bool {
    c != '_' && c != '\n'
}

fn underscore_em_content(c: char, first: bool, _: bool) -> bool {
    c != '_' && c != '\n' && !(first && js_space(c))
}

fn star_next(c: char) -> bool {
    c != '*' && !js_word(c)
}

fn underscore_next(c: char) -> bool {
    c != '_' && !js_word(c)
}

fn replace_emphasis(source: &str) -> String {
    let source = replace_marked(
        source,
        "**",
        "<strong>",
        "</strong>",
        |_, at| Some(at),
        |c, _, _| c != '*' && c != '\n',
        |_| true,
    );
    let source = replace_marked(
        &source,
        "__",
        "<strong>",
        "</strong>",
        underscore_prefix,
        plain_content,
        underscore_next,
    );
    let source = replace_marked(
        &source,
        "*",
        "<em>",
        "</em>",
        star_prefix,
        star_content,
        star_next,
    );
    let source = replace_marked(
        &source,
        "_",
        "<em>",
        "</em>",
        underscore_prefix,
        underscore_em_content,
        underscore_next,
    );
    replace_marked(
        &source,
        "~~",
        "<del>",
        "</del>",
        |_, at| Some(at),
        |c, _, _| c != '~' && c != '\n',
        |_| true,
    )
}

fn restore(text: &str, unit: char, items: &[String]) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(position) = rest.find(unit) {
        out.push_str(&rest[..position]);
        let after = &rest[position + unit.len_utf8()..];
        if let Some(end) = after.find(unit)
            && let Ok(index) = after[..end].parse::<usize>()
            && let Some(item) = items.get(index)
        {
            out.push_str(item);
            rest = &after[end + unit.len_utf8()..];
            continue;
        }
        out.push(unit);
        rest = after;
    }
    out.push_str(rest);
    out
}

/// The page's `inline()`: one paragraph or heading of source into its inline markup.
pub fn inline(source: &str) -> String {
    inline_with(source, &|_| false)
}

pub(crate) fn inline_with(source: &str, failed: FailedFavicon<'_>) -> String {
    let mut text: String = source
        .chars()
        .filter(|c| !matches!(c, '\u{0}'..='\u{3}'))
        .collect();
    let mut codes = Vec::new();
    text = replace_code(&text, &mut codes);
    let mut maths = Vec::new();
    text = replace_math(&text, &mut maths);
    text = esc(&text);
    let mut links = Vec::new();
    text = replace_images(&text, &mut links, failed);
    text = replace_links(&text, &mut links, failed);
    text = replace_autolinks(&text, &mut links, failed);
    text = bare_web_links(&text, &mut links, failed);
    text = replace_emphasis(&text);
    text = text.replace('\n', "<br>");
    text = restore(&text, '\u{1}', &links);
    text = restore(&text, '\u{2}', &maths);
    let codes: Vec<String> = codes
        .iter()
        .map(|code| format!("<code>{code}</code>"))
        .collect();
    restore(&text, '\u{0}', &codes)
}

// ---------------------------------------------------------------------------------------------------
// Markdown blocks
// ---------------------------------------------------------------------------------------------------

fn fence(line: &str) -> Option<(char, usize, String)> {
    let mut index = 0;
    while line[index..].chars().next().is_some_and(js_space) {
        index += line[index..].chars().next().expect("boundary").len_utf8();
    }
    let marker = line[index..].chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let mut end = index;
    while line[end..].starts_with(marker) {
        end += 1;
    }
    let run = end - index;
    if run < 3 {
        return None;
    }
    while line[end..].chars().next().is_some_and(js_space) {
        end += line[end..].chars().next().expect("boundary").len_utf8();
    }
    let mut info = String::new();
    let rest = line[end..].chars();
    for c in rest {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '#' | '.' | '-') {
            info.push(c);
        } else {
            break;
        }
    }
    Some((marker, run, info))
}

fn display_math(line: &str) -> Option<(usize, &'static str)> {
    let mut index = 0;
    while line[index..].chars().next().is_some_and(js_space) {
        index += line[index..].chars().next().expect("boundary").len_utf8();
    }
    if line[index..].starts_with("$$") {
        Some((index, "$$"))
    } else if line[index..].starts_with("\\[") {
        Some((index, "\\]"))
    } else {
        None
    }
}

fn heading(line: &str) -> Option<(usize, String)> {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &line[hashes..];
    if !rest.chars().next().is_some_and(js_space) {
        return None;
    }
    let content = trim_start_js(rest);
    if content.ends_with('#') {
        let hashes_start = content
            .rfind(|c| c != '#')
            .map(|index| {
                index
                    + content[index..]
                        .chars()
                        .next()
                        .expect("boundary")
                        .len_utf8()
            })
            .unwrap_or(0);
        if hashes_start > 0
            && content[..hashes_start]
                .chars()
                .next_back()
                .is_some_and(js_space)
        {
            let mut cut = hashes_start;
            while content[..cut].chars().next_back().is_some_and(js_space) {
                let c = content[..cut].chars().next_back().expect("boundary");
                cut -= c.len_utf8();
            }
            return Some((hashes, content[..cut].to_owned()));
        }
    }
    Some((hashes, content.to_owned()))
}

fn horizontal_rule(line: &str) -> bool {
    let trimmed = trim_js(line);
    let Some(marker) = trimmed.chars().next() else {
        return false;
    };
    if !matches!(marker, '-' | '*' | '_') {
        return false;
    }
    let mut count = 0;
    for c in trimmed.chars() {
        if c == marker {
            count += 1;
        } else if !js_space(c) {
            return false;
        }
    }
    count >= 3
}

fn table_row(line: &str) -> bool {
    let trimmed = trim_js(line);
    trimmed.len() >= 2 && trimmed.starts_with('|') && trimmed.ends_with('|')
}

fn table_separator(line: &str) -> bool {
    let trimmed = trim_js(line);
    let trimmed = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix('|').unwrap_or(trimmed);
    let mut dash = false;
    for c in trimmed.chars() {
        if c == '-' {
            dash = true;
        } else if !(js_space(c) || c == ':' || c == '|') {
            return false;
        }
    }
    dash
}

fn cells(row: &str) -> Vec<String> {
    let trimmed = trim_js(row);
    let trimmed = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let trimmed = match trimmed.strip_suffix('|') {
        Some(rest) if !rest.ends_with('\\') => rest,
        _ => trimmed,
    };
    let mut out = Vec::new();
    let mut cell = String::new();
    let mut code = false;
    for c in trimmed.chars() {
        if c == '`' {
            code = !code;
        }
        if c == '|' && !code && !cell.ends_with('\\') {
            out.push(trim_js(&cell).to_owned());
            cell.clear();
        } else {
            cell.push(c);
        }
    }
    out.push(trim_js(&cell).to_owned());
    out.into_iter()
        .map(|cell| cell.replace("\\|", "|"))
        .collect()
}

struct Item<'a> {
    indent: usize,
    marker: &'a str,
    ordered: bool,
    start: u32,
    text: &'a str,
}

fn list_item(line: &str) -> Option<Item<'_>> {
    let mut index = 0;
    while line[index..].chars().next().is_some_and(js_space) {
        index += line[index..].chars().next().expect("boundary").len_utf8();
    }
    let indent = line[..index].chars().count();
    let marker_start = index;
    let c = line[index..].chars().next()?;
    let ordered = c.is_ascii_digit();
    if ordered {
        while line[index..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
        {
            index += 1;
        }
        if !matches!(line[index..].chars().next(), Some('.') | Some(')')) {
            return None;
        }
        index += 1;
    } else if matches!(c, '-' | '*' | '+') {
        index += 1;
    } else {
        return None;
    }
    let marker = &line[marker_start..index];
    if !line[index..].chars().next().is_some_and(js_space) {
        return None;
    }
    while line[index..].chars().next().is_some_and(js_space) {
        index += line[index..].chars().next().expect("boundary").len_utf8();
    }
    let start = if ordered {
        marker[..marker.len() - 1].parse().unwrap_or(1)
    } else {
        1
    };
    Some(Item {
        indent,
        marker,
        ordered,
        start,
        text: &line[index..],
    })
}

fn quote_line(line: &str) -> Option<&str> {
    let mut index = 0;
    while line[index..].chars().next().is_some_and(js_space) {
        index += line[index..].chars().next().expect("boundary").len_utf8();
    }
    if !line[index..].starts_with('>') {
        return None;
    }
    index += 1;
    if line[index..].chars().next().is_some_and(js_space) {
        index += line[index..].chars().next().expect("boundary").len_utf8();
    }
    Some(&line[index..])
}

fn task_box(text: &str) -> Option<(bool, &str)> {
    let mut chars = text.chars();
    if chars.next() != Some('[') {
        return None;
    }
    let mark = chars.next()?;
    if !matches!(mark, ' ' | 'x' | 'X') || chars.next() != Some(']') {
        return None;
    }
    let rest = &text[3..];
    if !rest.chars().next().is_some_and(js_space) {
        return None;
    }
    Some((mark != ' ', rest.trim_start_matches(js_space)))
}

fn list_block(lines: &[&str], start: usize, failed: FailedFavicon<'_>) -> (String, usize) {
    let mut index = start;
    let mut stack: Vec<(usize, &'static str)> = Vec::new();
    let mut html = String::new();
    while index < lines.len() {
        let line = lines[index];
        let Some(item) = list_item(line) else {
            if trim_js(line).is_empty() {
                let next = lines.get(index + 1).copied().unwrap_or("");
                if !stack.is_empty()
                    && (list_item(next).is_some()
                        || (next.chars().take_while(|c| js_space(*c)).count() >= 2
                            && next.chars().any(|c| !js_space(c))))
                {
                    index += 1;
                    continue;
                }
                break;
            }
            if line.chars().next().is_some_and(js_space) && !stack.is_empty() {
                if let Some((marker, run, info)) = fence(line) {
                    let closing: String = std::iter::repeat_n(marker, run).collect();
                    let lead: String = line.chars().take_while(|c| js_space(*c)).collect();
                    let mut body = Vec::new();
                    index += 1;
                    while index < lines.len() && !trim_js(lines[index]).starts_with(&closing) {
                        body.push(lines[index]);
                        index += 1;
                    }
                    let body: Vec<&str> = body
                        .into_iter()
                        .map(|body| {
                            body.strip_prefix(&lead)
                                .unwrap_or_else(|| body.trim_start_matches(js_space))
                        })
                        .collect();
                    html.push_str(&code_block(&body.join("\n"), &info));
                    index += 1;
                    continue;
                }
                html.push_str("<br>");
                html.push_str(&inline_with(trim_js(line), failed));
                index += 1;
                continue;
            }
            break;
        };
        let tag = if item.ordered { "ol" } else { "ul" };
        while stack
            .last()
            .is_some_and(|(indent, _)| item.indent < *indent)
        {
            let (_, open) = stack.pop().expect("checked");
            html.push_str("</li></");
            html.push_str(open);
            html.push('>');
        }
        if stack.is_empty() || item.indent > stack.last().expect("nonempty").0 {
            stack.push((item.indent, tag));
            if item.ordered && item.start != 1 {
                html.push_str(&format!("<ol start=\"{}\">", item.start));
            } else {
                html.push('<');
                html.push_str(tag);
                html.push('>');
            }
        } else {
            html.push_str("</li>");
        }
        if let Some((on, rest)) = task_box(item.text) {
            html.push_str(r#"<li class="task"><span class="box"#);
            if on {
                html.push_str(" on");
            }
            html.push_str(r#""></span>"#);
            html.push_str(&inline_with(rest, failed));
        } else {
            html.push_str("<li>");
            html.push_str(&inline_with(item.text, failed));
        }
        let _ = item.marker;
        index += 1;
    }
    while let Some((_, tag)) = stack.pop() {
        html.push_str("</li></");
        html.push_str(tag);
        html.push('>');
    }
    (html, index)
}

/// The page's `markdown()`: the model's text into the blocks the page shows.
pub fn markdown(source: &str) -> String {
    markdown_with(source, &|_| false)
}

pub(crate) fn markdown_with(source: &str, failed: FailedFavicon<'_>) -> String {
    let source = source.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = source.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let flush = |para: &mut Vec<&str>, out: &mut Vec<String>| {
        if !para.is_empty() {
            out.push(format!("<p>{}</p>", inline_with(&para.join("\n"), failed)));
            para.clear();
        }
    };
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if let Some((marker, run, info)) = fence(line) {
            flush(&mut para, &mut out);
            let closing: String = std::iter::repeat_n(marker, run).collect();
            index += 1;
            let mut body = Vec::new();
            while index < lines.len() && !trim_js(lines[index]).starts_with(&closing) {
                body.push(lines[index]);
                index += 1;
            }
            out.push(code_block(&body.join("\n"), &info));
            index += 1;
        } else if let Some((start, close)) = display_math(line) {
            let rest = &line[start + 2..];
            let mut body = Vec::new();
            let mut end = rest.find(close);
            let mut line_index = index;
            if let Some(position) = end {
                body.push(rest[..position].to_owned());
            } else {
                body.push(rest.to_owned());
                line_index = index + 1;
                while line_index < lines.len() && !lines[line_index].contains(close) {
                    body.push(lines[line_index].to_owned());
                    line_index += 1;
                }
                if line_index < lines.len() {
                    end = lines[line_index].find(close);
                    if let Some(position) = end {
                        body.push(lines[line_index][..position].to_owned());
                    }
                }
            }
            let after = if let Some(position) = end {
                let source_line = if line_index == index {
                    rest
                } else {
                    lines[line_index]
                };
                &source_line[position + close.len()..]
            } else {
                ""
            };
            if end.is_none() || !trim_js(after).is_empty() {
                para.push(line);
                index += 1;
                continue;
            }
            flush(&mut para, &mut out);
            out.push(math_html(&body.join("\n"), true, true));
            index = line_index + 1;
        } else if let Some((level, content)) = heading(line) {
            flush(&mut para, &mut out);
            out.push(format!(
                "<h{level}>{}</h{level}>",
                inline_with(&content, failed)
            ));
            index += 1;
        } else if horizontal_rule(line) {
            flush(&mut para, &mut out);
            out.push("<hr>".to_owned());
            index += 1;
        } else if table_row(line)
            && lines
                .get(index + 1)
                .is_some_and(|next| table_separator(next))
        {
            flush(&mut para, &mut out);
            let head = cells(line);
            index += 2;
            let mut rows = Vec::new();
            while index < lines.len() && table_row(lines[index]) {
                rows.push(cells(lines[index]));
                index += 1;
            }
            let mut html = String::from(r#"<div class="table"><table><thead><tr>"#);
            for cell in &head {
                html.push_str("<th>");
                html.push_str(&inline_with(cell, failed));
                html.push_str("</th>");
            }
            html.push_str("</tr></thead><tbody>");
            for row in &rows {
                html.push_str("<tr>");
                for cell in row {
                    html.push_str("<td>");
                    html.push_str(&inline_with(cell, failed));
                    html.push_str("</td>");
                }
                html.push_str("</tr>");
            }
            html.push_str("</tbody></table></div>");
            out.push(html);
        } else if list_item(line).is_some() {
            flush(&mut para, &mut out);
            let (html, next) = list_block(&lines, index, failed);
            out.push(html);
            index = next;
        } else if quote_line(line).is_some() {
            flush(&mut para, &mut out);
            let mut quote = Vec::new();
            while index < lines.len() {
                match quote_line(lines[index]) {
                    Some(text) => quote.push(text),
                    None => break,
                }
                index += 1;
            }
            out.push(format!(
                "<blockquote>{}</blockquote>",
                markdown_with(&quote.join("\n"), failed)
            ));
        } else if trim_js(line).is_empty() {
            flush(&mut para, &mut out);
            index += 1;
        } else {
            para.push(line);
            index += 1;
        }
    }
    flush(&mut para, &mut out);
    out.join("\n")
}

// ---------------------------------------------------------------------------------------------------
// Diffs
// ---------------------------------------------------------------------------------------------------

/// The language a preview or diff colours a file as, by the page's `langOf()`.
pub fn lang_of(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or("").to_lowercase();
    data::map(data::EXT_LANG, &name)
        .or_else(|| {
            let extension = name.rsplit('.').next().unwrap_or("");
            data::map(data::EXT_LANG, extension)
        })
        .unwrap_or("")
}

struct DiffFile {
    path: String,
    rows: Vec<String>,
}

fn diff_cell(row: Option<&(String, usize)>, lang: &str) -> String {
    let Some((line, number)) = row else {
        return r#"<div class="d-empty"></div>"#.to_owned();
    };
    let class = if line.starts_with("@@") {
        "d-hunk"
    } else if line.starts_with('+') {
        "d-add"
    } else if line.starts_with('-') {
        "d-del"
    } else {
        "d-ctx"
    };
    if line.starts_with("Binary files") {
        return r#"<div class="d-note">Binary file</div>"#.to_owned();
    }
    let text = if class == "d-hunk" {
        line.as_str()
    } else {
        line.get(1..).unwrap_or("")
    };
    let body = if class == "d-hunk" {
        esc(text)
    } else if !lang.is_empty() {
        highlight(text, lang)
    } else {
        esc(text)
    };
    let numbers = if class == "d-hunk" {
        String::new()
    } else {
        format!(
            concat!(
                r#"<span class="d-num" data-line="{number}" "#,
                r#"title="Comment on line {number}" role="button" tabindex="-1">{number}</span>"#
            ),
            number = number
        )
    };
    let sign = match class {
        "d-add" => "+",
        "d-del" => "−",
        _ => "",
    };
    let body = if body.is_empty() { " " } else { &body };
    format!(
        r#"<div class="{class}">{numbers}<span class="d-sign">{sign}</span><span class="d-text">{body}</span></div>"#
    )
}

/// The page's `diffHtml()`: one block per file, with numbered added, removed and context lines.
pub fn diff_html(patch: &str, split: bool) -> String {
    let mut files: Vec<DiffFile> = Vec::new();
    let mut current: Option<usize> = None;
    for line in patch.split('\n') {
        if line.starts_with("diff --git ") {
            let path = line
                .find(" b/")
                .map(|position| line[position + 3..].to_owned())
                .unwrap_or_else(|| line[11..].to_owned());
            files.push(DiffFile {
                path,
                rows: Vec::new(),
            });
            current = Some(files.len() - 1);
        } else if let Some(index) = current
            && ![
                "index ",
                "--- ",
                "+++ ",
                "new file",
                "deleted file",
                "old mode",
                "new mode",
                "similarity",
            ]
            .iter()
            .any(|prefix| line.starts_with(prefix))
        {
            files[index].rows.push(line.to_owned());
        }
    }
    let mut out = String::new();
    for file in &mut files {
        while file.rows.last().is_some_and(|line| line.is_empty()) {
            file.rows.pop();
        }
        let lang = lang_of(&file.path);
        let mut old = 0usize;
        let mut new = 0usize;
        let mut numbered: Vec<(String, usize)> = Vec::with_capacity(file.rows.len());
        for line in &file.rows {
            if let Some(hunk) = line.strip_prefix("@@ -") {
                let digits: String = hunk.chars().take_while(|c| c.is_ascii_digit()).collect();
                old = digits.parse().unwrap_or(0);
                let plus = hunk
                    .find(" +")
                    .map(|position| &hunk[position + 2..])
                    .unwrap_or("");
                let digits: String = plus.chars().take_while(|c| c.is_ascii_digit()).collect();
                new = digits.parse().unwrap_or(0);
                numbered.push((line.clone(), 0));
            } else if line.starts_with('+') {
                numbered.push((line.clone(), new));
                new += 1;
            } else if line.starts_with('-') {
                numbered.push((line.clone(), old));
                old += 1;
            } else if line.starts_with(' ') {
                old += 1;
                numbered.push((line.clone(), new));
                new += 1;
            } else {
                numbered.push((line.clone(), 0));
            }
        }
        let mut rows = String::new();
        let mut index = 0;
        while index < numbered.len() {
            let line = &numbered[index].0;
            if !split {
                rows.push_str(&diff_cell(Some(&numbered[index]), lang));
                index += 1;
                continue;
            }
            if line.starts_with('-') || line.starts_with('+') {
                let mut removed = Vec::new();
                let mut added = Vec::new();
                while index < numbered.len() && numbered[index].0.starts_with('-') {
                    removed.push(numbered[index].clone());
                    index += 1;
                }
                while index < numbered.len() && numbered[index].0.starts_with('+') {
                    added.push(numbered[index].clone());
                    index += 1;
                }
                for pair in 0..removed.len().max(added.len()) {
                    rows.push_str(r#"<div class="d-pair">"#);
                    rows.push_str(&diff_cell(removed.get(pair), lang));
                    rows.push_str(&diff_cell(added.get(pair), lang));
                    rows.push_str("</div>");
                }
            } else if line.starts_with(' ') {
                rows.push_str(r#"<div class="d-pair">"#);
                rows.push_str(&diff_cell(Some(&numbered[index]), lang));
                rows.push_str(&diff_cell(Some(&numbered[index]), lang));
                rows.push_str("</div>");
                index += 1;
            } else {
                rows.push_str(&diff_cell(Some(&numbered[index]), lang));
                index += 1;
            }
        }
        let width = file
            .rows
            .iter()
            .map(|line| {
                line.chars()
                    .skip(1)
                    .map(|c| if c as u32 > 255 { 2 } else { 1 })
                    .sum::<usize>()
            })
            .max()
            .unwrap_or(0)
            .max(12)
            + 10;
        out.push_str(&format!(
            concat!(
                r#"<details class="d-file" data-path="{}" open><summary>{}{}</summary>"#,
                r#"<div class="d-body{}" style="--split-width:{width}ch">{rows}</div></details>"#
            ),
            esc(&file.path),
            file_icon(&file.path),
            esc(&file.path),
            if split { " split" } else { "" },
            width = width,
            rows = rows
        ));
    }
    out
}
