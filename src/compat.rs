//! `CompatToolMapping` in Steam's text `config/config.vdf`: which Proton
//! (or other compatibility tool) each appid runs with.
//!
//! The file is several thousand lines of Steam's own state, so it is never
//! parsed and re-serialised as a whole. Only the `CompatToolMapping` block is
//! located (by indentation, the way Steam writes it) and the one entry being
//! changed is spliced in or out; every other byte is left alone.
//!
//! ```text
//! \t\t\t\t"CompatToolMapping"
//! \t\t\t\t{
//! \t\t\t\t\t"3162540917"
//! \t\t\t\t\t{
//! \t\t\t\t\t\t"name"\t\t"GE-Proton10-34"
//! \t\t\t\t\t\t"config"\t\t""
//! \t\t\t\t\t\t"priority"\t\t"250"
//! \t\t\t\t\t}
//! \t\t\t\t}
//! ```

use anyhow::{Result, bail};
use std::collections::BTreeMap;

/// The quoted tokens on one line: `\t"name"\t\t"x"` -> `["name", "x"]`.
fn tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut tok = String::new();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    if let Some(n) = chars.next() {
                        tok.push(n);
                    }
                }
                '"' => break,
                c => tok.push(c),
            }
        }
        out.push(tok);
    }
    out
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches('\t').len()]
}

/// Line indexes of the mapping block: (indent, index of `{`, index of `}`).
fn find_block(lines: &[&str]) -> Option<(String, usize, usize)> {
    for (i, line) in lines.iter().enumerate() {
        let ind = indent_of(line);
        if line[ind.len()..] != *"\"CompatToolMapping\"" {
            continue;
        }
        if lines.get(i + 1) != Some(&format!("{ind}{{").as_str()) {
            continue;
        }
        let close = format!("{ind}}}");
        let end = lines[i + 2..].iter().position(|l| *l == close)? + i + 2;
        return Some((ind.to_string(), i + 1, end));
    }
    None
}

/// (appid, first line, last line) of every entry inside the block.
fn entries(lines: &[&str], ind: &str, open: usize, close: usize) -> Vec<(String, usize, usize)> {
    let entry_ind = format!("{ind}\t");
    let entry_close = format!("{entry_ind}}}");
    let mut out = Vec::new();
    let mut i = open + 1;
    while i < close {
        let line = lines[i];
        if indent_of(line) == entry_ind && lines.get(i + 1) == Some(&format!("{entry_ind}{{").as_str()) {
            let id = tokens(line).into_iter().next().unwrap_or_default();
            if let Some(end) = lines[i + 2..close].iter().position(|l| *l == entry_close) {
                let end = end + i + 2;
                out.push((id, i, end));
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// appid -> tool name, for every entry in the mapping.
pub fn read(text: &str) -> BTreeMap<String, String> {
    let lines: Vec<&str> = text.split('\n').collect();
    let Some((ind, open, close)) = find_block(&lines) else { return BTreeMap::new() };
    entries(&lines, &ind, open, close)
        .into_iter()
        .filter_map(|(id, start, end)| {
            lines[start + 2..end].iter().find_map(|l| {
                let t = tokens(l);
                (t.len() == 2 && t[0] == "name").then(|| (id.clone(), t[1].clone()))
            })
        })
        .collect()
}

/// `text` with `appid` mapped to `tool` (replacing any existing entry; the
/// new entry goes first in the block, where Steam itself puts new ones).
pub fn set(text: &str, appid: u32, tool: &str) -> Result<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    let Some((ind, open, close)) = find_block(&lines) else { bail!("no CompatToolMapping section in config.vdf") };
    let id = appid.to_string();
    let e = format!("{ind}\t");
    let entry = [
        format!("{e}\"{id}\""),
        format!("{e}{{"),
        format!("{e}\t\"name\"\t\t\"{}\"", tool.replace('\\', "\\\\").replace('"', "\\\"")),
        format!("{e}\t\"config\"\t\t\"\""),
        format!("{e}\t\"priority\"\t\t\"250\""),
        format!("{e}}}"),
    ];
    let skip = entries(&lines, &ind, open, close).into_iter().find(|(eid, _, _)| *eid == id);
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + entry.len());
    for (i, line) in lines.iter().enumerate() {
        if let Some((_, s, en)) = &skip
            && (*s..=*en).contains(&i) {
                continue;
            }
        out.push(line.to_string());
        if i == open {
            out.extend(entry.iter().cloned());
        }
    }
    Ok(out.join("\n"))
}

/// `text` without the entry for `appid`; `None` if there was none.
pub fn remove(text: &str, appid: u32) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    let (ind, open, close) = find_block(&lines)?;
    let id = appid.to_string();
    let (_, s, e) = entries(&lines, &ind, open, close).into_iter().find(|(eid, _, _)| *eid == id)?;
    let kept: Vec<&str> = lines.iter().enumerate().filter(|(i, _)| *i < s || *i > e).map(|(_, l)| *l).collect();
    Some(kept.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\"InstallConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"CompatToolMapping\"\n\t\t{\n\t\t\t\"111\"\n\t\t\t{\n\t\t\t\t\"name\"\t\t\"GE-Proton10-34\"\n\t\t\t\t\"config\"\t\t\"\"\n\t\t\t\t\"priority\"\t\t\"250\"\n\t\t\t}\n\t\t\t\"222\"\n\t\t\t{\n\t\t\t\t\"name\"\t\t\"proton_experimental\"\n\t\t\t\t\"config\"\t\t\"\"\n\t\t\t\t\"priority\"\t\t\"250\"\n\t\t\t}\n\t\t}\n\t\t\"Other\"\t\t\"x\"\n\t}\n}\n";

    #[test]
    fn reads_mapping() {
        let m = read(SAMPLE);
        assert_eq!(m.get("111").unwrap(), "GE-Proton10-34");
        assert_eq!(m.get("222").unwrap(), "proton_experimental");
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn set_adds_and_replaces() {
        let t = set(SAMPLE, 333, "GE-Proton11-14").unwrap();
        assert_eq!(read(&t).get("333").unwrap(), "GE-Proton11-14");
        assert_eq!(read(&t).len(), 3);
        let t = set(&t, 111, "proton_9").unwrap();
        let m = read(&t);
        assert_eq!(m.get("111").unwrap(), "proton_9");
        assert_eq!(m.len(), 3);
        assert!(t.ends_with("\t\t\"Other\"\t\t\"x\"\n\t}\n}\n"));
    }

    #[test]
    fn remove_then_set_back_is_stable() {
        let t = remove(SAMPLE, 222).unwrap();
        assert_eq!(read(&t).len(), 1);
        assert!(remove(&t, 222).is_none());
        // removing and re-adding the first entry reproduces the original
        let t = remove(SAMPLE, 111).unwrap();
        assert_eq!(set(&t, 111, "GE-Proton10-34").unwrap(), SAMPLE);
    }

    #[test]
    fn missing_block_is_an_error() {
        assert!(set("\"x\"\n{\n}\n", 1, "t").is_err());
        assert!(read("garbage").is_empty());
    }

    /// The real config.vdf parses and set+remove of an unused appid is a no-op.
    #[test]
    fn real_config_untouched_by_set_remove() {
        let env = crate::env::Env::detect();
        for root in &env.steam_roots {
            if let Ok(text) = std::fs::read_to_string(root.join("config/config.vdf")) {
                if find_block(&text.split('\n').collect::<Vec<_>>()).is_none() {
                    continue;
                }
                let t = set(&text, 1, "test-tool").unwrap();
                assert_eq!(read(&t).get("1").map(String::as_str), Some("test-tool"));
                if !read(&text).contains_key("1") {
                    assert_eq!(remove(&t, 1).unwrap(), text);
                }
            }
        }
    }
}
