//! The page's TeX subset, ported from `tex()` and `mathHtml()` in `src/freehand/web/md.js`.
//!
//! Native MathML is the output: no TeX runtime, no font download and no script. The parser is
//! deliberately bounded (depth, steps, cells, rows and source length) and returns `None` for
//! anything it cannot draw, so the caller can keep the source visible as escaped text.

use crate::markdown::{esc, trim_js};
use crate::markdown_data as data;

fn tag(name: &str, body: &str, attrs: &str) -> String {
    format!("<{name}{attrs}>{body}</{name}>")
}

fn row(body: &str) -> String {
    tag("mrow", body, "")
}

fn op(text: &str, attrs: &str) -> String {
    tag("mo", &esc(text), attrs)
}

fn js_space(c: char) -> bool {
    crate::markdown::js_space(c)
}

fn starts_with(chars: &[char], at: usize, text: &str) -> bool {
    text.chars()
        .enumerate()
        .all(|(offset, want)| chars.get(at + offset) == Some(&want))
}

fn starts_with_command(chars: &[char], at: usize, name: &str) -> bool {
    let mut index = at;
    for want in name.chars() {
        if chars.get(index) != Some(&want) {
            return false;
        }
        index += 1;
    }
    match chars.get(index) {
        Some(c) => !c.is_ascii_alphanumeric() && *c != '_',
        None => true,
    }
}

fn starts_with_letter_command(chars: &[char], at: usize, name: &str) -> bool {
    let mut index = at;
    for want in name.chars() {
        if chars.get(index) != Some(&want) {
            return false;
        }
        index += 1;
    }
    !chars.get(index).is_some_and(|c| c.is_ascii_alphabetic())
}

#[derive(Clone)]
struct Node {
    html: String,
    limits: bool,
    force_limits: bool,
}

impl Node {
    fn plain(html: String) -> Node {
        Node {
            html,
            limits: false,
            force_limits: false,
        }
    }
}

#[derive(Clone, Copy)]
enum Stop<'a> {
    Group,
    Bracket,
    Display,
    Right,
    Cell(&'a str),
}

struct Tex {
    src: Vec<char>,
    at: usize,
    depth: u32,
    steps: u32,
    display: bool,
}

impl Tex {
    fn skip(&mut self) {
        while let Some(&c) = self.src.get(self.at) {
            if js_space(c) {
                self.at += 1;
            } else if c == '%' {
                while self.src.get(self.at).is_some_and(|c| *c != '\n') {
                    self.at += 1;
                }
            } else {
                break;
            }
        }
    }

    fn read_command(&mut self) -> Option<String> {
        if self.src.get(self.at) != Some(&'\\') {
            return None;
        }
        self.at += 1;
        let first = *self.src.get(self.at)?;
        if first == '\n' {
            return None;
        }
        if first.is_ascii_alphabetic() {
            let start = self.at;
            while self
                .src
                .get(self.at)
                .is_some_and(|c| c.is_ascii_alphabetic())
            {
                self.at += 1;
            }
            return Some(self.src[start..self.at].iter().collect());
        }
        self.at += 1;
        Some(first.to_string())
    }

    fn raw(&mut self) -> Option<String> {
        self.skip();
        if self.src.get(self.at) != Some(&'{') {
            return None;
        }
        self.at += 1;
        let start = self.at;
        let mut nested = 1u32;
        while let Some(&ch) = self.src.get(self.at) {
            self.at += 1;
            if ch == '\\' {
                self.at += 1;
                continue;
            }
            if ch == '{' {
                nested += 1;
                if nested > 64 {
                    return None;
                }
            } else if ch == '}' {
                nested -= 1;
                if nested == 0 {
                    return Some(self.src[start..self.at - 1].iter().collect());
                }
            }
        }
        None
    }

    fn group(&mut self) -> Option<String> {
        self.skip();
        if self.src.get(self.at) != Some(&'{') {
            return self.atom(true).map(|node| node.html);
        }
        self.at += 1;
        let html = self.seq(Stop::Group)?;
        if self.src.get(self.at) != Some(&'}') {
            return None;
        }
        self.at += 1;
        Some(html)
    }

    fn delimiter(&mut self) -> Option<String> {
        self.skip();
        let value = match self.src.get(self.at) {
            Some('\\') => self.read_command()?,
            Some(&c) => {
                self.at += 1;
                c.to_string()
            }
            None => return None,
        };
        let aliases: &[(&str, &str)] = &[
            ("lvert", "|"),
            ("rvert", "|"),
            ("lVert", "‖"),
            ("rVert", "‖"),
            ("lparen", "("),
            ("rparen", ")"),
        ];
        let text = aliases
            .iter()
            .find(|(name, _)| *name == value)
            .map(|(_, text)| *text)
            .or_else(|| data::map(data::SYMBOLS, &value))
            .unwrap_or(&value);
        if text == "." {
            return Some(String::new());
        }
        let one = {
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Some(c),
                _ => None,
            }
        };
        let allowed = "()[]{}|‖⟨⟩⌊⌋⌈⌉/\\↑↓↕⇑⇓⇕";
        if !one.is_some_and(|c| allowed.contains(c)) {
            return None;
        }
        Some(op(text, r#" stretchy="true" fence="true""#))
    }

    fn ending(&self, env: &str) -> bool {
        if env == "substack" {
            self.src.get(self.at) == Some(&'}')
        } else if !env.is_empty() {
            starts_with(&self.src, self.at, "\\end")
        } else {
            self.at == self.src.len()
        }
    }

    fn finish(&mut self, env: &str) -> Option<()> {
        if env == "substack" {
            self.at += 1;
        } else if !env.is_empty() && (self.read_command()? != "end" || self.raw()?.as_str() != env)
        {
            return None;
        }
        Some(())
    }

    fn table(&mut self, env: &str) -> Option<String> {
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut cells: Vec<String> = Vec::new();
        let mut alignment = String::new();
        if env == "array" {
            let spec: String = self.raw()?.chars().filter(|c| !js_space(*c)).collect();
            let ok = (1..=32).contains(&spec.chars().count())
                && spec.chars().all(|c| matches!(c, 'l' | 'c' | 'r'));
            if !ok {
                return None;
            }
            alignment = spec
                .chars()
                .map(|c| match c {
                    'l' => "left",
                    'c' => "center",
                    _ => "right",
                })
                .collect::<Vec<_>>()
                .join(" ");
        }
        loop {
            self.steps += 1;
            if self.steps > 6000 || cells.len() >= 32 || rows.len() >= 256 {
                return None;
            }
            cells.push(self.seq(Stop::Cell(env))?);
            self.skip();
            if self.ending(env) {
                rows.push(cells);
                self.finish(env)?;
                break;
            }
            if self.src.get(self.at) == Some(&'&') {
                self.at += 1;
                continue;
            }
            if !starts_with(&self.src, self.at, "\\\\") {
                return None;
            }
            self.at += 2;
            rows.push(cells);
            cells = Vec::new();
            self.skip();
            if self.ending(env) {
                self.finish(env)?;
                break;
            }
        }
        if env.is_empty() && rows.len() == 1 && rows[0].len() == 1 {
            return Some(rows[0][0].clone());
        }
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        if columns > 32 || rows.len() > 256 {
            return None;
        }
        if env.starts_with("align") || env.starts_with("split") {
            alignment = (0..columns)
                .map(|i| if i % 2 == 1 { "left" } else { "right" })
                .collect::<Vec<_>>()
                .join(" ");
        } else if env == "cases" {
            alignment = "left left".to_owned();
        }
        let aligned = env.starts_with("align") || env.starts_with("split");
        let attrs = format!(
            r#" columnalign="{}" class="{}""#,
            if alignment.is_empty() {
                "center"
            } else {
                &alignment
            },
            if aligned { "m-aligned" } else { "m-matrix" }
        );
        let aligns: Vec<&str> = if alignment.is_empty() {
            vec!["center"]
        } else {
            alignment.split(' ').collect()
        };
        let mut body = String::new();
        for cells in &rows {
            body.push_str("<mtr>");
            for (index, cell) in cells.iter().enumerate() {
                let align = aligns
                    .get(index)
                    .unwrap_or_else(|| aligns.last().expect("at least one alignment"));
                body.push_str(&tag("mtd", cell, &format!(r#" class="m-{align}""#)));
            }
            body.push_str("</mtr>");
        }
        let html = tag("mtable", &body, &attrs);
        let fences: &[(&str, &str, &str)] = &[
            ("pmatrix", "(", ")"),
            ("bmatrix", "[", "]"),
            ("Bmatrix", "{", "}"),
            ("vmatrix", "|", "|"),
            ("Vmatrix", "‖", "‖"),
            ("cases", "{", ""),
        ];
        let Some((_, left, right)) = fences.iter().find(|(name, _, _)| *name == env) else {
            return Some(html);
        };
        let mut fenced = op(left, r#" stretchy="true" fence="true""#);
        fenced.push_str(&html);
        if !right.is_empty() {
            fenced.push_str(&op(right, r#" stretchy="true" fence="true""#));
        }
        Some(row(&fenced))
    }

    fn command(&mut self) -> Option<Node> {
        let name = self.read_command()?;
        if ["frac", "dfrac", "tfrac", "binom", "dbinom", "tbinom"].contains(&name.as_str()) {
            let binom = name.ends_with("binom");
            let mut html = tag(
                "mfrac",
                &(self.group()? + &self.group()?),
                if binom { r#" linethickness="0""# } else { "" },
            );
            if binom {
                html = row(&(op("(", "") + &html + &op(")", "")));
            }
            if name.starts_with('d') || name.starts_with('t') {
                html = tag(
                    "mstyle",
                    &html,
                    &format!(r#" displaystyle="{}""#, name.starts_with('d')),
                );
            }
            return Some(Node::plain(html));
        }
        if name == "sqrt" {
            self.skip();
            let mut index = String::new();
            if self.src.get(self.at) == Some(&'[') {
                self.at += 1;
                index = self.seq(Stop::Bracket)?;
                if self.src.get(self.at) != Some(&']') {
                    return None;
                }
                self.at += 1;
            }
            let html = if index.is_empty() {
                tag("msqrt", &self.group()?, "")
            } else {
                tag("mroot", &(self.group()? + &index), "")
            };
            return Some(Node::plain(html));
        }
        if name == "left" {
            let left = self.delimiter()?;
            let body = self.seq(Stop::Right)?;
            if self.read_command()? != "right" {
                return None;
            }
            let right = self.delimiter()?;
            return Some(Node::plain(row(&(left + &body + &right))));
        }
        if name == "middle" {
            return Some(Node::plain(self.delimiter()?));
        }
        if matches!(
            name.as_str(),
            "big"
                | "Big"
                | "bigg"
                | "Bigg"
                | "bigl"
                | "bigr"
                | "bigm"
                | "Bigl"
                | "Bigr"
                | "Bigm"
                | "biggl"
                | "biggr"
                | "biggm"
                | "Biggl"
                | "Biggr"
                | "Biggm"
        ) {
            let base = name.trim_end_matches(['l', 'r', 'm']);
            let size = match base {
                "big" => "1.2em",
                "Big" => "1.6em",
                "bigg" => "2em",
                _ => "2.4em",
            };
            let delimiter = self.delimiter()?;
            let replaced = delimiter.replacen(
                "<mo ",
                &format!(r#"<mo minsize="{size}" maxsize="{size}" "#),
                1,
            );
            return Some(Node::plain(replaced));
        }
        if name == "substack" {
            self.skip();
            if self.src.get(self.at) != Some(&'{') {
                return None;
            }
            self.at += 1;
            let body = self.table("substack")?;
            return Some(Node::plain(tag(
                "mstyle",
                &body,
                r#" displaystyle="false""#,
            )));
        }
        if name == "begin" {
            let env = self.raw()?;
            if !data::MATH_ENVS.contains(&env.as_str()) {
                return None;
            }
            return Some(Node::plain(self.table(&env)?));
        }
        if ["text", "textrm", "textit", "textbf", "mbox", "operatorname"].contains(&name.as_str()) {
            let limits = name == "operatorname" && self.src.get(self.at) == Some(&'*');
            if limits {
                self.at += 1;
            }
            let text = self.raw()?;
            let special = "{}%$&#_\\ ";
            let chars: Vec<char> = text.chars().collect();
            for (index, c) in chars.iter().enumerate() {
                if *c == '\\' {
                    match chars.get(index + 1) {
                        Some(next) if special.contains(*next) => {}
                        _ => return None,
                    }
                }
            }
            let mut plain = String::new();
            let mut index = 0;
            while index < chars.len() {
                if chars[index] == '\\' {
                    plain.push(*chars.get(index + 1)?);
                    index += 2;
                } else {
                    plain.push(chars[index]);
                    index += 1;
                }
            }
            let attrs = match name.as_str() {
                "textbf" => r#" class="m-textbf""#,
                "textit" => r#" class="m-textit""#,
                _ => "",
            };
            let html = tag(
                if name == "operatorname" {
                    "mo"
                } else {
                    "mtext"
                },
                &esc(&plain),
                attrs,
            );
            return Some(Node {
                html,
                limits,
                force_limits: false,
            });
        }
        if let Some((_, alphabet)) = data::MATH_ALPHABETS.iter().find(|(key, _)| *key == name) {
            let body = self.group()?;
            return Some(Node::plain(accent_alphabet(&body, alphabet)));
        }
        if let Some((_, style)) = data::MATH_STYLES.iter().find(|(key, _)| *key == name) {
            return Some(Node::plain(tag(
                "mstyle",
                &self.group()?,
                &format!(r#" mathvariant="{style}" class="m-{name}""#),
            )));
        }
        if let Some((_, accent)) = data::ACCENTS.iter().find(|(key, _)| *key == name) {
            let below = name == "underline" || name == "underbrace";
            let body = self.group()? + &op(accent, r#" stretchy="true""#);
            let html = tag(
                if below { "munder" } else { "mover" },
                &body,
                if below {
                    r#" accentunder="true""#
                } else {
                    r#" accent="true""#
                },
            );
            return Some(Node {
                html,
                limits: false,
                force_limits: name.ends_with("brace"),
            });
        }
        if ["overset", "underset", "stackrel"].contains(&name.as_str()) {
            let over = self.group()?;
            let base = self.group()?;
            return Some(Node::plain(tag(
                if name == "underset" {
                    "munder"
                } else {
                    "mover"
                },
                &(base + &over),
                "",
            )));
        }
        if [
            "displaystyle",
            "textstyle",
            "scriptstyle",
            "scriptscriptstyle",
        ]
        .contains(&name.as_str())
        {
            let previous = self.display;
            self.display = name == "displaystyle";
            let body = self.seq(Stop::Display);
            self.display = previous;
            let body = body?;
            let size = match name.as_str() {
                "scriptstyle" => "1",
                "scriptscriptstyle" => "2",
                _ => "0",
            };
            return Some(Node::plain(tag(
                "mstyle",
                &body,
                &format!(
                    r#" displaystyle="{}" scriptlevel="{size}""#,
                    name == "displaystyle"
                ),
            )));
        }
        if let Some(width) = data::map(data::MATH_SPACES, &name) {
            return Some(Node::plain(format!(r#"<mspace width="{width}"></mspace>"#)));
        }
        if name == "pmod" {
            return Some(Node::plain(row(&(op("(", "")
                + &tag("mi", "mod", "")
                + &self.group()?
                + &op(")", "")))));
        }
        if data::NAMES.binary_search(&name.as_str()).is_ok() {
            let text = if name == "bmod" { "mod" } else { &name };
            return Some(Node {
                html: tag("mo", text, r#" form="prefix""#),
                limits: matches!(
                    name.as_str(),
                    "lim" | "limsup" | "liminf" | "max" | "min" | "sup" | "inf"
                ),
                force_limits: false,
            });
        }
        if let Some(symbol) = data::map(data::SYMBOLS, &name) {
            let large = matches!(
                name.as_str(),
                "sum"
                    | "prod"
                    | "coprod"
                    | "int"
                    | "iint"
                    | "iiint"
                    | "oint"
                    | "bigcup"
                    | "bigcap"
                    | "bigvee"
                    | "bigwedge"
                    | "bigoplus"
                    | "bigotimes"
            );
            let mut chars = symbol.chars();
            let identifier = match (chars.next(), chars.next()) {
                (Some(c), None) => crate::markdown::is_letter(c),
                _ => false,
            };
            let html = if identifier {
                tag("mi", &esc(symbol), "")
            } else {
                op(symbol, if large { r#" largeop="true""# } else { "" })
            };
            return Some(Node {
                html,
                limits: large && !name.ends_with("int"),
                force_limits: false,
            });
        }
        None
    }

    fn atom(&mut self, single: bool) -> Option<Node> {
        self.depth += 1;
        if self.depth > 64 {
            return None;
        }
        self.steps += 1;
        if self.steps > 6000 {
            return None;
        }
        let result = self.atom_inner(single);
        self.depth -= 1;
        result
    }

    fn atom_inner(&mut self, single: bool) -> Option<Node> {
        self.skip();
        let c = *self.src.get(self.at)?;
        if matches!(c, '}' | '_' | '^' | '&') {
            return None;
        }
        if c == '\\' {
            return self.command();
        }
        if c == '{' {
            return self.group().map(Node::plain);
        }
        if single && c.is_ascii_digit() {
            self.at += 1;
            return Some(Node::plain(tag("mn", &c.to_string(), "")));
        }
        if !single {
            let start = self.at;
            let mut index = self.at;
            let mut digits = 0;
            while self.src.get(index).is_some_and(|c| c.is_ascii_digit()) {
                index += 1;
                digits += 1;
            }
            if digits > 0 {
                if self.src.get(index) == Some(&'.')
                    && self.src.get(index + 1).is_some_and(|c| c.is_ascii_digit())
                {
                    index += 2;
                    while self.src.get(index).is_some_and(|c| c.is_ascii_digit()) {
                        index += 1;
                    }
                }
                let text: String = self.src[start..index].iter().collect();
                self.at = index;
                return Some(Node::plain(tag("mn", &text, "")));
            }
            if c == '.' && self.src.get(index + 1).is_some_and(|c| c.is_ascii_digit()) {
                let mut end = index + 2;
                while self.src.get(end).is_some_and(|c| c.is_ascii_digit()) {
                    end += 1;
                }
                let text: String = self.src[start..end].iter().collect();
                self.at = end;
                return Some(Node::plain(tag("mn", &text, "")));
            }
        }
        self.at += 1;
        if crate::markdown::is_letter(c) || crate::markdown::is_number(c) {
            return Some(Node::plain(tag("mi", &esc(&c.to_string()), "")));
        }
        if c == '~' {
            return Some(Node::plain(
                r#"<mspace width=".333em"></mspace>"#.to_owned(),
            ));
        }
        let text = match c {
            '-' => "−".to_owned(),
            '*' => "∗".to_owned(),
            '\'' => "′".to_owned(),
            _ => c.to_string(),
        };
        let attrs = if matches!(c, '(' | ')' | '[' | ']') {
            r#" stretchy="false""#
        } else {
            ""
        };
        Some(Node::plain(tag("mo", &esc(&text), attrs)))
    }

    fn scripted(&mut self) -> Option<String> {
        let base = self.atom(false)?;
        let mut sub = String::new();
        let mut sup = String::new();
        let mut limits = base.force_limits || (base.limits && self.display);
        let mut html = base.html;
        loop {
            self.skip();
            let mode = if starts_with_letter_command(&self.src, self.at, "\\limits") {
                Some(true)
            } else if starts_with_letter_command(&self.src, self.at, "\\nolimits") {
                Some(false)
            } else {
                None
            };
            if let Some(mode) = mode {
                self.at += if mode { 7 } else { 9 };
                limits = mode;
                if limits && (html.starts_with("<mo ") || html.starts_with("<mo>")) {
                    html = html.replacen("<mo", "<mo movablelimits=\"false\"", 1);
                }
                continue;
            }
            let Some(&kind) = self.src.get(self.at) else {
                break;
            };
            if !matches!(kind, '_' | '^' | '\'') {
                break;
            }
            self.at += 1;
            if kind == '\'' {
                if !sup.is_empty() {
                    return None;
                }
                let mut primes = "′".to_owned();
                while self.src.get(self.at) == Some(&'\'') {
                    primes.push('′');
                    self.at += 1;
                }
                sup = op(&primes, "");
            } else if kind == '_' {
                if !sub.is_empty() {
                    return None;
                }
                sub = self.group()?;
            } else {
                if !sup.is_empty() {
                    return None;
                }
                sup = self.group()?;
            }
        }
        if sub.is_empty() && sup.is_empty() {
            return Some(html);
        }
        let name = if limits {
            if !sub.is_empty() && !sup.is_empty() {
                "munderover"
            } else if !sub.is_empty() {
                "munder"
            } else {
                "mover"
            }
        } else if !sub.is_empty() && !sup.is_empty() {
            "msubsup"
        } else if !sub.is_empty() {
            "msub"
        } else {
            "msup"
        };
        Some(tag(name, &(html + &sub + &sup), ""))
    }

    fn stop(&self, stop: Stop<'_>) -> bool {
        match stop {
            Stop::Group => self.src.get(self.at) == Some(&'}'),
            Stop::Bracket => self.src.get(self.at) == Some(&']'),
            Stop::Display => {
                matches!(self.src.get(self.at), Some('}') | Some('&'))
                    || starts_with(&self.src, self.at, "\\\\")
                    || starts_with_command(&self.src, self.at, "\\end")
                    || starts_with_command(&self.src, self.at, "\\right")
            }
            Stop::Right => starts_with_command(&self.src, self.at, "\\right"),
            Stop::Cell(env) => {
                self.ending(env)
                    || self.src.get(self.at) == Some(&'&')
                    || starts_with(&self.src, self.at, "\\\\")
            }
        }
    }

    fn seq(&mut self, stop: Stop<'_>) -> Option<String> {
        self.depth += 1;
        if self.depth > 64 {
            return None;
        }
        let mut out = String::new();
        self.skip();
        while self.at < self.src.len() && !self.stop(stop) {
            out.push_str(&self.scripted()?);
            self.skip();
        }
        self.depth -= 1;
        Some(row(&out))
    }
}

fn accent_alphabet(body: &str, alphabet: &data::Alphabet) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some(start) = rest.find("<mi>") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        let mut chars = after.chars();
        let Some(letter) = chars.next() else {
            out.push_str("<mi>");
            rest = after;
            continue;
        };
        if !letter.is_ascii_alphabetic() || !after[letter.len_utf8()..].starts_with("</mi>") {
            out.push_str("<mi>");
            rest = after;
            continue;
        }
        let tail = &after[letter.len_utf8() + 5..];
        let mapped = alphabet
            .exceptions
            .iter()
            .find(|(key, _)| *key == letter)
            .map(|(_, text)| (*text).to_owned())
            .or_else(|| {
                let base = if letter.is_ascii_uppercase() {
                    alphabet.upper
                } else {
                    alphabet.lower
                };
                let offset = (letter as u32) - if letter.is_ascii_uppercase() { 65 } else { 97 };
                char::from_u32(base + offset).map(|c| c.to_string())
            });
        match mapped {
            Some(mapped) => {
                out.push_str(&tag("mi", &mapped, r#" mathvariant="normal""#));
            }
            None => out.push_str(&format!("<mi>{letter}</mi>")),
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// The page's `mathHtml()`: native MathML for the bounded subset, escaped source otherwise.
pub fn math_html(source: &str, display: bool, block: bool) -> String {
    let source = trim_js(source);
    let class = if display { "math display" } else { "math" };
    let drawn = if source.encode_utf16().count() > 12000 {
        None
    } else {
        let mut tex = Tex {
            src: source.chars().collect(),
            at: 0,
            depth: 0,
            steps: 0,
            display,
        };
        tex.table("")
    };
    let Some(drawn) = drawn else {
        return format!(r#"<code class="{class} m-src">{}</code>"#, esc(source));
    };
    let element = if block { "div" } else { "span" };
    format!(
        concat!(
            r#"<{element} class="{class}" title="{}"><math "#,
            r#"xmlns="http://www.w3.org/1998/Math/MathML" display="{}"><semantics>{drawn}"#,
            r#"<annotation encoding="application/x-tex">{}</annotation></semantics></math></{element}>"#
        ),
        esc(source),
        if display { "block" } else { "inline" },
        esc(source),
        element = element,
        class = class,
        drawn = drawn
    )
}
