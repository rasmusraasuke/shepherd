use std::ops::Range;

use serde_json::Value;

use super::{Encoding, from_lsp, hover_text};
use crate::editor::buffer::Pos;

#[derive(Clone, Debug, PartialEq)]
pub struct TextEdit {
    pub start: Pos,
    pub end: Pos,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Completion {
    pub label: String,
    pub detail: String,
    pub kind: u64,
    pub filter: String,
    pub range: Option<(Pos, Pos)>,
    pub text: String,
    pub snippet: bool,
    pub extra: Vec<TextEdit>,
    pub signature: String,
    pub documentation: Option<String>,
    pub item: Value,
    pub resolved: bool,
}

impl Completion {
    pub fn badge(&self) -> char {
        match self.kind {
            2 | 3 => 'f',
            4 => 'c',
            5 | 10 => 'p',
            6 => 'v',
            7 | 22 => 'C',
            8 => 'I',
            9 => 'M',
            13 => 'E',
            20 => 'e',
            21 => 'K',
            14 => 'k',
            15 => 's',
            25 => 'T',
            _ => '·',
        }
    }

    pub fn resolve(&mut self, resolved: &Value) {
        if !resolved.is_object() {
            return;
        }
        self.signature = signature(resolved);
        self.documentation = hover_text(&resolved["documentation"]);
    }

    pub fn docs(&self) -> Option<String> {
        let signature = (!self.signature.is_empty() && self.signature != self.detail)
            .then(|| format!("```\n{}\n```", self.signature));
        let parts: Vec<String> = signature
            .into_iter()
            .chain(self.documentation.clone())
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    pub fn expanded(&self) -> (String, Range<usize>) {
        if self.snippet {
            return expand_snippet(&self.text);
        }
        let end = self.text.chars().count();
        (self.text.clone(), end..end)
    }
}

pub fn text_edits(edits: &Value, lines: &[String], encoding: Encoding) -> Vec<TextEdit> {
    edits
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|edit| {
            let range = &edit["range"];
            range.is_object().then_some(())?;
            Some(TextEdit {
                start: from_lsp(lines, &range["start"], encoding),
                end: from_lsp(lines, &range["end"], encoding),
                text: edit["newText"].as_str()?.to_string(),
            })
        })
        .collect()
}

pub fn parse(result: &Value, lines: &[String], encoding: Encoding) -> (Vec<Completion>, bool) {
    let (items, incomplete) = match result {
        Value::Array(items) => (items.as_slice(), false),
        Value::Object(_) => (
            result["items"].as_array().map_or(&[][..], Vec::as_slice),
            result["isIncomplete"].as_bool().unwrap_or(false),
        ),
        _ => (&[][..], false),
    };
    let mut sorted: Vec<(String, Completion)> = items
        .iter()
        .filter_map(|item| {
            let completion = completion(item, lines, encoding)?;
            let sort = item["sortText"].as_str().unwrap_or(&completion.label);
            Some((sort.to_string(), completion))
        })
        .collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    (
        sorted.into_iter().map(|(_, item)| item).collect(),
        incomplete,
    )
}

fn completion(item: &Value, lines: &[String], encoding: Encoding) -> Option<Completion> {
    let label = item["label"].as_str()?.to_string();
    let range_of = |range: &Value| {
        range.is_object().then(|| {
            (
                from_lsp(lines, &range["start"], encoding),
                from_lsp(lines, &range["end"], encoding),
            )
        })
    };
    let edit = &item["textEdit"];
    let range = range_of(&edit["range"]).or_else(|| range_of(&edit["insert"]));
    let text = edit["newText"]
        .as_str()
        .or(item["insertText"].as_str())
        .unwrap_or(&label)
        .to_string();
    let extra = text_edits(&item["additionalTextEdits"], lines, encoding);
    let detail = plain(
        [&item["labelDetails"]["detail"], &item["detail"]]
            .into_iter()
            .find_map(Value::as_str)
            .unwrap_or_default(),
    );
    let documentation = hover_text(&item["documentation"]);
    Some(Completion {
        filter: item["filterText"].as_str().unwrap_or(&label).to_string(),
        signature: signature(item),
        resolved: documentation.is_some(),
        documentation,
        item: item.clone(),
        label,
        detail,
        kind: item["kind"].as_u64().unwrap_or(0),
        range,
        text,
        snippet: item["insertTextFormat"].as_u64() == Some(2),
        extra,
    })
}

fn signature(item: &Value) -> String {
    plain(item["detail"].as_str().unwrap_or_default())
}

fn plain(text: &str) -> String {
    let digit = |rest: &str| rest.starts_with(|c: char| c.is_ascii_digit());
    let tabstop = text.match_indices('$').any(|(at, _)| {
        let rest = &text[at + 1..];
        digit(rest) || rest.strip_prefix('{').is_some_and(digit)
    });
    let text = if tabstop {
        expand_snippet(text).0
    } else {
        text.to_string()
    };
    text.trim().to_string()
}

#[derive(Default)]
struct Snippet {
    text: String,
    length: usize,
    stops: Vec<(usize, Range<usize>)>,
}

impl Snippet {
    fn push(&mut self, c: char) {
        self.text.push(c);
        self.length += 1;
    }
}

pub fn expand_snippet(snippet: &str) -> (String, Range<usize>) {
    let chars: Vec<char> = snippet.chars().collect();
    let mut out = Snippet::default();
    let mut at = 0;
    read(&chars, &mut at, &mut out, false);
    let chosen = out
        .stops
        .iter()
        .filter(|(number, _)| *number > 0)
        .min_by_key(|(number, _)| *number)
        .or_else(|| out.stops.iter().find(|(number, _)| *number == 0))
        .map(|(_, range)| range.clone())
        .unwrap_or(out.length..out.length);
    (out.text, chosen)
}

fn read(chars: &[char], at: &mut usize, out: &mut Snippet, nested: bool) {
    while let Some(&c) = chars.get(*at) {
        let next = chars.get(*at + 1).copied();
        match (c, next) {
            ('}', _) if nested => {
                *at += 1;
                return;
            }
            ('\\', Some(escaped @ ('$' | '}' | '\\'))) => {
                out.push(escaped);
                *at += 2;
            }
            ('$', Some('{')) => {
                *at += 2;
                let (number, name) = name(chars, at);
                let start = out.length;
                match chars.get(*at) {
                    Some(':') => {
                        *at += 1;
                        read(chars, at, out, true);
                    }
                    Some('|') => {
                        *at += 1;
                        let mut first = true;
                        while let Some(&c) = chars.get(*at) {
                            *at += 1;
                            match c {
                                '|' => break,
                                ',' => first = false,
                                c if first => out.push(c),
                                _ => {}
                            }
                        }
                        *at += usize::from(chars.get(*at) == Some(&'}'));
                    }
                    Some('}') => *at += 1,
                    _ if name.is_empty() => {
                        out.push('$');
                        out.push('{');
                        continue;
                    }
                    _ => {}
                }
                if let Some(number) = number {
                    out.stops.push((number, start..out.length));
                }
            }
            ('$', Some(next)) if next.is_alphanumeric() || next == '_' => {
                *at += 1;
                if let (Some(number), _) = name(chars, at) {
                    out.stops.push((number, out.length..out.length));
                }
            }
            _ => {
                out.push(c);
                *at += 1;
            }
        }
    }
}

fn name(chars: &[char], at: &mut usize) -> (Option<usize>, String) {
    let start = *at;
    while chars
        .get(*at)
        .is_some_and(|c| c.is_alphanumeric() || *c == '_')
    {
        *at += 1;
    }
    let name: String = chars[start..*at].iter().collect();
    (name.parse().ok(), name)
}
