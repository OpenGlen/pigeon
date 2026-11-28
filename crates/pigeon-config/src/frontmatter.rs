//! A small reader for the YAML-style header of SKILL.md and agent files:
//! `key: value` lines, quoted strings, `[a, b]` and `- item` lists, and `|`/`>` blocks.

use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Str(String),
    List(Vec<String>),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            Value::List(_) => None,
        }
    }
    /// A list, or a comma-separated string as a list.
    pub fn as_list(&self) -> Vec<String> {
        match self {
            Value::List(v) => v.clone(),
            Value::Str(s) => s
                .split(',')
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .collect(),
        }
    }
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s[1..s.len() - 1].replace("\\\"", "\"").replace("''", "'")
    } else {
        s.to_string()
    }
}

/// Parse the header; `None` when the text has no `---` header.
pub fn parse(text: &str) -> Option<BTreeMap<String, Value>> {
    let t = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = t.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let body: Vec<&str> = lines.take_while(|l| l.trim_end() != "---").collect();
    let mut out = BTreeMap::new();
    let mut i = 0;
    while i < body.len() {
        let line = body[i];
        i += 1;
        if line.trim().is_empty()
            || line.trim_start().starts_with('#')
            || line.starts_with(' ')
            || line.starts_with('\t')
        {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim().to_string();
        let v = v.trim();
        // Indented continuation lines belong to this key.
        let mut cont = Vec::new();
        while i < body.len()
            && (body[i].starts_with(' ') || body[i].starts_with('\t') || body[i].trim().is_empty())
        {
            cont.push(body[i]);
            i += 1;
        }
        let value = if v == "|" || v == ">" || v.starts_with("|-") || v.starts_with(">-") {
            let joined: Vec<&str> = cont.iter().map(|l| l.trim()).collect();
            let sep = if v.starts_with('|') { "\n" } else { " " };
            Value::Str(joined.join(sep).trim().to_string())
        } else if v.is_empty() && cont.iter().any(|l| l.trim_start().starts_with("- ")) {
            Value::List(
                cont.iter()
                    .filter_map(|l| l.trim_start().strip_prefix("- "))
                    .map(unquote)
                    .collect(),
            )
        } else if v.starts_with('[') && v.ends_with(']') {
            Value::List(
                v[1..v.len() - 1]
                    .split(',')
                    .map(unquote)
                    .filter(|x| !x.is_empty())
                    .collect(),
            )
        } else {
            // A plain value may continue on indented lines.
            let mut s = unquote(v);
            for l in cont.iter().filter(|l| !l.trim().is_empty()) {
                s.push(' ');
                s.push_str(l.trim());
            }
            Value::Str(s)
        };
        out.insert(key, value);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_headers() {
        let h = parse("---\nname: pdf\ndescription: \"Read PDFs: text, tables\"\ntools: Read, Grep\nlist:\n  - a\n  - 'b'\nflow: [x, \"y\"]\nlong: >\n  one\n  two\nmodel: inherit\n---\nbody").unwrap();
        assert_eq!(h["name"].as_str(), Some("pdf"));
        assert_eq!(h["description"].as_str(), Some("Read PDFs: text, tables"));
        assert_eq!(h["tools"].as_list(), vec!["Read", "Grep"]);
        assert_eq!(h["list"], Value::List(vec!["a".into(), "b".into()]));
        assert_eq!(h["flow"].as_list(), vec!["x", "y"]);
        assert_eq!(h["long"].as_str(), Some("one two"));
        assert_eq!(h["model"].as_str(), Some("inherit"));
        assert!(parse("no header").is_none());
    }
}
