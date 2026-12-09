//! Inline Markdown inside a block's text.

use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InlineStyle {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineSpan {
    pub range: Range<usize>,
    pub source_start: usize,
    pub style: InlineStyle,
    pub link: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RichText {
    text: String,
    spans: Vec<InlineSpan>,
    source_len: usize,
}

impl RichText {
    pub fn parse(source: &str) -> Self {
        let mut parser = Parser { source, rich: RichText { source_len: source.len(), ..Self::default() } };
        parser.parse(0..source.len(), InlineStyle::default(), None);
        parser.rich
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn spans(&self) -> &[InlineSpan] {
        &self.spans
    }

    pub fn links(&self) -> impl Iterator<Item = (Range<usize>, &str)> {
        self.spans.iter().filter_map(|span| span.link.as_deref().map(|url| (span.range.clone(), url)))
    }

    pub fn source_offset(&self, rendered: usize) -> usize {
        let span = self
            .spans
            .iter()
            .find(|span| span.range.start <= rendered && rendered < span.range.end)
            .or_else(|| self.spans.iter().rev().find(|span| span.range.end <= rendered));
        match span {
            Some(span) => span.source_start + rendered.min(span.range.end) - span.range.start,
            None if rendered == 0 => 0,
            None => self.source_len,
        }
    }
}

struct Parser<'a> {
    source: &'a str,
    rich: RichText,
}

impl Parser<'_> {
    fn parse(&mut self, range: Range<usize>, style: InlineStyle, link: Option<&str>) {
        let source = self.source;
        let end = range.end;
        let mut ix = range.start;
        while ix < end {
            let rest = &source[ix..end];
            let next = rest.chars().next().unwrap_or_default();

            if next == '\\'
                && let Some(escaped) = rest[1..].chars().next().filter(|c| is_escapable(*c))
            {
                let start = ix + 1;
                self.push(start..start + escaped.len_utf8(), style, link);
                ix = start + escaped.len_utf8();
                continue;
            }

            if next == '`'
                && let Some(close) = rest[1..].find('`').filter(|close| *close > 0)
            {
                let inner = ix + 1..ix + 1 + close;
                self.push(inner, InlineStyle { code: true, ..style }, link);
                ix += close + 2;
                continue;
            }

            if rest.starts_with("**")
                && let Some(close) = closing_double_star(&rest[2..])
            {
                let inner = ix + 2..ix + 2 + close;
                self.parse(inner, InlineStyle { bold: true, ..style }, link);
                ix += close + 4;
                continue;
            }

            if next == '*'
                && !rest.starts_with("**")
                && let Some(close) = closing_single_star(&rest[1..])
            {
                let inner = ix + 1..ix + 1 + close;
                self.parse(inner, InlineStyle { italic: true, ..style }, link);
                ix += close + 2;
                continue;
            }

            if next == '['
                && link.is_none()
                && let Some(parsed) = parse_link(rest)
            {
                let label = ix + 1..ix + 1 + parsed.label_len;
                let url = &rest[parsed.url.clone()];
                self.parse(label, style, Some(url));
                ix += parsed.len;
                continue;
            }

            self.push(ix..ix + next.len_utf8(), style, link);
            ix += next.len_utf8();
        }
    }

    fn push(&mut self, source: Range<usize>, style: InlineStyle, link: Option<&str>) {
        let piece = &self.source[source.clone()];
        let start = self.rich.text.len();
        self.rich.text.push_str(piece);
        if let Some(last) = self.rich.spans.last_mut()
            && last.style == style
            && last.link.as_deref() == link
            && last.range.end == start
            && last.source_start + last.range.len() == source.start
        {
            last.range.end += piece.len();
            return;
        }
        self.rich.spans.push(InlineSpan {
            range: start..start + piece.len(),
            source_start: source.start,
            style,
            link: link.map(str::to_owned),
        });
    }
}

fn is_escapable(c: char) -> bool {
    matches!(c, '\\' | '*' | '`' | '[' | ']' | '(' | ')' | '_' | '#')
}

fn closing_double_star(rest: &str) -> Option<usize> {
    if rest.starts_with(char::is_whitespace) || rest.starts_with("**") {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut ix = 1;
    while ix < bytes.len() {
        if bytes[ix] == b'*' {
            let run = bytes[ix..].iter().take_while(|b| **b == b'*').count();
            if run >= 2 && !rest[..ix].ends_with(char::is_whitespace) {
                return Some(ix + run - 2);
            }
            ix += run;
        } else {
            ix += 1;
        }
    }
    None
}

fn closing_single_star(rest: &str) -> Option<usize> {
    if rest.starts_with(char::is_whitespace) {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut ix = 0;
    while ix < bytes.len() {
        if bytes[ix] == b'*' {
            let run = bytes[ix..].iter().take_while(|b| **b == b'*').count();
            if ix > 0 && run % 2 == 1 && !rest[..ix].ends_with(char::is_whitespace) {
                return Some(ix + run - 1);
            }
            ix += run;
        } else {
            ix += 1;
        }
    }
    None
}

struct ParsedLink {
    label_len: usize,
    url: Range<usize>,
    len: usize,
}

fn parse_link(rest: &str) -> Option<ParsedLink> {
    let mut depth = 0usize;
    let mut label_end = None;
    for (ix, c) in rest.char_indices().skip(1) {
        match c {
            '[' => depth += 1,
            ']' if depth == 0 => {
                label_end = Some(ix);
                break;
            }
            ']' => depth -= 1,
            '\n' => return None,
            _ => {}
        }
    }
    let label_end = label_end.filter(|end| *end > 1)?;
    let after = &rest[label_end + 1..];
    if !after.starts_with('(') {
        return None;
    }
    let close = after.find(')')?;
    let url_start = label_end + 2;
    let url = url_start..label_end + 1 + close;
    if url.is_empty() || rest[url.clone()].contains(char::is_whitespace) {
        return None;
    }
    Some(ParsedLink { label_len: label_end - 1, url, len: label_end + close + 2 })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marker {
    Bold,
    Italic,
    Code,
}

impl Marker {
    fn text(self) -> &'static str {
        match self {
            Marker::Bold => "**",
            Marker::Italic => "*",
            Marker::Code => "`",
        }
    }

    fn is_applied(self, before: usize, after: usize) -> bool {
        match self {
            Marker::Bold => before >= 2 && after >= 2,
            Marker::Italic => before % 2 == 1 && after % 2 == 1,
            Marker::Code => before >= 1 && after >= 1,
        }
    }
}

pub fn toggle_marker(text: &str, selection: Range<usize>, marker: Marker) -> (String, Range<usize>) {
    let mark = marker.text();
    let mark_char = mark.as_bytes()[0];
    let len = mark.len();
    let Range { start, end } = selection;

    let before = text.as_bytes()[..start].iter().rev().take_while(|b| **b == mark_char).count();
    let after = text.as_bytes()[end..].iter().take_while(|b| **b == mark_char).count();
    if marker.is_applied(before, after) {
        let unwrapped = [&text[..start - len], &text[start..end], &text[end + len..]].concat();
        return (unwrapped, start - len..end - len);
    }

    let selected = &text[start..end];
    let inner_before = selected.bytes().take_while(|b| *b == mark_char).count();
    let inner_after = selected.bytes().rev().take_while(|b| *b == mark_char).count();
    if selected.len() >= 2 * len && inner_before < selected.len() && marker.is_applied(inner_before, inner_after) {
        let unwrapped = [&text[..start], &selected[len..selected.len() - len], &text[end..]].concat();
        return (unwrapped, start..end - 2 * len);
    }

    let wrapped = [&text[..start], mark, selected, mark, &text[end..]].concat();
    (wrapped, start + len..end + len)
}
