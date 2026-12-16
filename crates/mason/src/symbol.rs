//! The `symbol` tool: where something in the C++ code is defined and used,
//! from clangd. This file holds everything that is particular to clangd.
//!
//! clangd starts afresh for each question, in the agent's container, so it
//! always reads the agent's latest edits and nothing is left running beside
//! its other commands. Its index of the task's module is made beforehand, by
//! `quarry task index`, from the source as the agent first gets it.
//!
//! The index reaches the container as an archive the harness sends in. The
//! agent could change the copy there, which would only spoil its own answers.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::lsp::Client;
use crate::tools::has_hidden_part;
use pit::Sandbox;

/// Where the index is unpacked, in the agent's home, which is in memory.
pub const INDEX_DIR: &str = "/home/agent/.symbol";
/// One question, clangd's start included.
const QUERY_TIME: Duration = Duration::from_secs(60);
const FILE_TIME: Duration = Duration::from_secs(20);
const MAX_INDEX_BYTES: u64 = 256 << 20;
const MAX_SOURCE_BYTES: usize = 16 << 20;
const MAX_NAME: usize = 200;
/// Symbols of one name whose uses are listed; more get only their place.
const MAX_WITH_USES: usize = 8;
const MAX_SYMBOLS: usize = 20;
/// Other declarations listed for each symbol.
const MAX_DECLARED: usize = 5;
/// Uses listed for all symbols together.
const MAX_USES: usize = 60;
const MAX_LINE: usize = 160;

/// What clangd is asked, and what came back, for the log.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub symbols: usize,
    pub uses: usize,
}

/// clangd's command line. It ignores settings files in the project, which the
/// agent can write, and never runs a compiler to ask about its folders.
pub fn clangd(limit: Duration, cpus: u32) -> Vec<String> {
    [
        "timeout",
        "-s",
        "KILL",
        &limit.as_secs().max(1).to_string(),
        "clangd-19",
        &format!("--compile-commands-dir={INDEX_DIR}"),
        "--enable-config=false",
        "--background-index",
        "--background-index-priority=normal",
        &format!("-j={}", cpus.max(1)),
        "--clang-tidy=false",
        "--limit-results=100",
        "--limit-references=1000",
        "--pch-storage=memory",
        "--log=error",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// Answers one `symbol` call.
///
/// # Errors
///
/// Returns a message for the model: a bad name, or clangd not answering.
pub fn lookup(
    sandbox: &Sandbox,
    symbol: &task::Symbol,
    name: &str,
) -> Result<(String, Counts), String> {
    let name = clean_name(name)?;
    send_index(sandbox, symbol)?;
    let seed = read_file(sandbox, &symbol.seed)?;
    let command = sandbox.command_with_input(&clangd(QUERY_TIME, sandbox.limits().cpus));
    let mut client = Client::start(command, QUERY_TIME)?;
    let mut read = |path: &str| read_file(sandbox, path);
    let found = ask(&mut client, name, (&symbol.seed, &seed), &mut read);
    client.stop();
    let found = found?;
    if found.is_empty() {
        return Ok((
            format!(
                "No symbol named {name} in {}. Names are case-sensitive; `Class::name` narrows one down. \
                 `symbol` doesn't cover the rest of the project: use `search` there.\n",
                covers(symbol)
            ),
            Counts::default(),
        ));
    }
    let counts = Counts {
        symbols: found.len(),
        uses: found.iter().flat_map(|s| &s.uses).map(BTreeSet::len).sum(),
    };
    let shown = plan(&found);
    let lines = read_lines(sandbox, &shown)?;
    let mut text = render(&found, &shown, &lines);
    text.push_str(&format!(
        "[Covers {}. For uses in the rest of the project, use `search`.]\n",
        covers(symbol)
    ));
    Ok((text, counts))
}

/// How the tool's reach is described to the model.
pub fn covers(symbol: &task::Symbol) -> String {
    format!(
        "the source in `{}/` and the headers it includes",
        symbol.module
    )
}

/// Checks a name from the model. `Class::name()` is taken as `Class::name`.
fn clean_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    let name = name.strip_suffix("()").unwrap_or(name);
    let name = name.strip_prefix("::").unwrap_or(name);
    if name.is_empty() || name.len() > MAX_NAME || name.chars().any(char::is_control) {
        return Err("give one name, such as `parse` or `Reader::parse`".to_owned());
    }
    Ok(name)
}

/// Puts the index in the container, unless it's there already. A container
/// that was restarted has lost it.
fn send_index(sandbox: &Sandbox, symbol: &task::Symbol) -> Result<(), String> {
    let ready = format!("{INDEX_DIR}/ready");
    if sandbox
        .exec(&words(&["test", "-f", &ready]), None, FILE_TIME, 0)?
        .success()
    {
        return Ok(());
    }
    let failed = |e: &dyn std::fmt::Display| format!("cannot read the symbol index: {e}");
    let size = std::fs::metadata(&symbol.index)
        .map_err(|e| failed(&e))?
        .len();
    if size > MAX_INDEX_BYTES {
        return Err(failed(&format!("it has {size} bytes")));
    }
    let archive = std::fs::read(&symbol.index).map_err(|e| failed(&e))?;
    // Marked ready last, so half an index, from a full disk for example, is
    // never taken for a whole one.
    let script = r#"rm -rf -- "$1" && mkdir -- "$1" && tar -x --no-same-owner -C "$1" -f - && touch -- "$1/ready""#;
    let done = sandbox.exec(
        &words(&["sh", "-c", script, "sh", INDEX_DIR]),
        Some(&archive),
        FILE_TIME,
        0,
    )?;
    if !done.success() {
        return Err(format!(
            "cannot unpack the symbol index: {}",
            done.stderr.trim()
        ));
    }
    Ok(())
}

fn words(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|a| (*a).to_owned()).collect()
}

/// A file's text, as the agent left it. One it removed counts as empty.
fn read_file(sandbox: &Sandbox, path: &str) -> Result<String, String> {
    let done = sandbox.exec(
        &words(&["cat", "--", path]),
        None,
        FILE_TIME,
        MAX_SOURCE_BYTES,
    )?;
    if done.stdout_cut {
        return Err(format!("{path} is too large"));
    }
    Ok(if done.success() {
        String::from_utf8_lossy(&done.stdout).into_owned()
    } else {
        String::new()
    })
}

/// A place in the source: its path, relative to the source, and the line,
/// counted from 1.
type Place = (String, u64);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Found {
    name: String,
    kind: &'static str,
    place: Place,
    /// Where else it is declared.
    declared: BTreeSet<Place>,
    /// `None` when they weren't looked up.
    uses: Option<BTreeSet<Place>>,
}

/// Puts the question to clangd.
fn ask(
    client: &mut Client,
    name: &str,
    seed: (&str, &str),
    read: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<Vec<Found>, String> {
    // clangd loads its index when the first file is opened.
    let mut opened = BTreeSet::new();
    open(client, &mut opened, &uri(seed.0), seed.1);
    client.wait_for_index()?;
    let answer = client.call("workspace/symbol", &json!({"query": name}))?;
    let mut matches: Vec<(Value, Found)> = Vec::new();
    for item in answer.as_array().into_iter().flatten() {
        if let Some(found) = matching(item, name)
            && !matches.iter().any(|(_, f)| *f == found)
        {
            matches.push((item["location"].clone(), found));
        }
    }
    // A class before the constructors that share its name.
    matches.sort_by_key(|(_, f)| f.kind == "constructor");
    for (location, found) in matches.iter_mut().take(MAX_WITH_USES) {
        let uri = location["uri"].as_str().unwrap_or_default();
        if !opened.contains(uri) {
            let text = read(&found.place.0)?;
            open(client, &mut opened, uri, &text);
        }
        let mut places = |declarations: bool| -> Result<BTreeSet<Place>, String> {
            let answer = client.call(
                "textDocument/references",
                &json!({
                    "textDocument": {"uri": uri},
                    "position": location["range"]["start"],
                    "context": {"includeDeclaration": declarations},
                }),
            )?;
            Ok(answer
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(place)
                .collect())
        };
        let uses = places(false)?;
        found.declared = places(true)?.difference(&uses).cloned().collect();
        found.declared.remove(&found.place);
        found.uses = Some(uses);
    }
    Ok(matches.into_iter().map(|(_, f)| f).collect())
}

fn open(client: &mut Client, opened: &mut BTreeSet<String>, uri: &str, text: &str) {
    client.notify(
        "textDocument/didOpen",
        &json!({"textDocument": {"uri": uri, "languageId": "cpp", "version": 1, "text": text}}),
    );
    opened.insert(uri.to_owned());
}

/// The symbol clangd found, if it's the one asked for: clangd matches
/// loosely, so `get` also finds `GetItem`.
fn matching(item: &Value, name: &str) -> Option<Found> {
    let (scope, last) = match name.rsplit_once("::") {
        Some((scope, last)) => (scope, last),
        None => ("", name),
    };
    if item["name"].as_str()? != last {
        return None;
    }
    let container = item["containerName"].as_str().unwrap_or_default();
    let within = scope.is_empty()
        || container == scope
        || container
            .strip_suffix(scope)
            .is_some_and(|before| before.ends_with("::"));
    if !within {
        return None;
    }
    Some(Found {
        name: if container.is_empty() {
            last.to_owned()
        } else {
            format!("{container}::{last}")
        },
        kind: kind(item["kind"].as_u64()),
        place: place(&item["location"])?,
        declared: BTreeSet::new(),
        uses: None,
    })
}

/// The protocol's numbers for what a symbol is.
fn kind(number: Option<u64>) -> &'static str {
    match number {
        Some(3) => "namespace",
        Some(5) => "class",
        Some(6) => "method",
        Some(8) => "field",
        Some(9) => "constructor",
        Some(10) => "enum",
        Some(12) => "function",
        Some(13) => "variable",
        Some(22) => "enum value",
        Some(23) => "struct",
        _ => "symbol",
    }
}

/// A place under the source that the agent may see; `None` for any other,
/// such as a system header.
fn place(location: &Value) -> Option<Place> {
    let path = decode(location["uri"].as_str()?.strip_prefix("file:///w/")?)?;
    if path.contains(['\n', '\0']) || path.starts_with('/') || has_hidden_part(Path::new(&path)) {
        return None;
    }
    let line = location["range"]["start"]["line"].as_u64()?;
    Some((path, line.checked_add(1)?))
}

/// Undoes a URI's `%20` for a space, and so on.
fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&b, after)) = rest.split_first() {
        if b == b'%' {
            let digits = std::str::from_utf8(after.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(digits, 16).ok()?);
            rest = &after[2..];
        } else {
            bytes.push(b);
            rest = after;
        }
    }
    String::from_utf8(bytes).ok()
}

fn uri(path: &str) -> String {
    let mut uri = "file:///w/".to_owned();
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            uri.push(char::from(b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// The places to show, in order.
fn plan(found: &[Found]) -> Vec<Place> {
    let mut left = MAX_USES;
    let mut shown = Vec::new();
    for f in found.iter().take(MAX_SYMBOLS) {
        shown.push(f.place.clone());
        shown.extend(f.declared.iter().take(MAX_DECLARED).cloned());
        for u in f.uses.iter().flatten().take(left) {
            shown.push(u.clone());
            left -= 1;
        }
    }
    shown
}

/// Those places' lines of code, one for each.
fn read_lines(sandbox: &Sandbox, places: &[Place]) -> Result<Vec<String>, String> {
    let input: String = places
        .iter()
        .map(|(path, line)| format!("{line} {path}\n"))
        .collect();
    // Each place gives exactly one line, empty if it can't be read.
    let script = r#"while read -r n p; do printf '%s\n' "$(sed -n "${n}{p;q}" -- "$p" 2>/dev/null | head -c 1000 | tr -d '\000')"; done"#;
    let done = sandbox.exec(
        &words(&["sh", "-c", script]),
        Some(input.as_bytes()),
        FILE_TIME,
        MAX_SOURCE_BYTES,
    )?;
    let mut lines: Vec<String> = String::from_utf8_lossy(&done.stdout)
        .lines()
        .map(|l| {
            let l = l.trim();
            if l.chars().count() > MAX_LINE {
                l.chars().take(MAX_LINE).chain(['…']).collect()
            } else {
                l.to_owned()
            }
        })
        .collect();
    lines.resize(places.len(), String::new());
    Ok(lines)
}

fn render(found: &[Found], shown: &[Place], lines: &[String]) -> String {
    let mut next = shown.iter().zip(lines);
    let mut line = || {
        next.next()
            .map(|((path, n), code)| format!("{path}:{n}: {code}\n"))
            .unwrap_or_default()
    };
    let mut left = MAX_USES;
    let mut text = String::new();
    for f in found.iter().take(MAX_SYMBOLS) {
        text.push_str(&format!("{} ({})\n  defined  {}", f.name, f.kind, line()));
        for _ in f.declared.iter().take(MAX_DECLARED) {
            text.push_str(&format!("  declared {}", line()));
        }
        if f.declared.len() > MAX_DECLARED {
            text.push_str(&format!(
                "  [{} more declarations not shown]\n",
                f.declared.len() - MAX_DECLARED
            ));
        }
        match &f.uses {
            None => text.push_str("  uses not looked up: too many symbols share this name\n"),
            Some(uses) if uses.is_empty() => {
                text.push_str("  no uses in the code covered here; there may be some elsewhere\n");
            }
            Some(uses) => {
                let show = uses.len().min(left);
                left -= show;
                text.push_str(&format!("  {} use(s)\n", uses.len()));
                for _ in 0..show {
                    text.push_str(&format!("    {}", line()));
                }
                if show < uses.len() {
                    text.push_str(&format!("    [{} more not shown]\n", uses.len() - show));
                }
            }
        }
    }
    if found.len() > MAX_SYMBOLS {
        text.push_str(&format!(
            "[{} more symbols with this name not shown]\n",
            found.len() - MAX_SYMBOLS
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(container: &str, name: &str, uri: &str, line: u64) -> Value {
        json!({"name": name, "containerName": container, "kind": 6,
            "location": {"uri": uri, "range": {"start": {"line": line, "character": 4}}}})
    }

    #[test]
    fn cleans_names_and_refuses_bad_ones() {
        assert_eq!(clean_name(" ::A::b() "), Ok("A::b"));
        for bad in ["", "()", "a\nb", &"x".repeat(201)] {
            assert!(clean_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn keeps_only_the_symbol_asked_for() {
        let at = "file:///w/m/a.cxx";
        let hit = |container, name, asked| matching(&item(container, name, at, 6), asked);
        assert_eq!(hit("N::A", "get", "get").unwrap().name, "N::A::get");
        assert_eq!(
            hit("N::A", "get", "A::get").unwrap().place,
            ("m/a.cxx".to_owned(), 7)
        );
        assert!(hit("A", "get", "A::get").is_some());
        assert!(hit("", "get", "get").is_some());
        for (container, name, asked) in [
            ("A", "GetItem", "get"),
            ("A", "Get", "get"),
            ("BA", "get", "A::get"),
            ("", "get", "A::get"),
            ("A::N", "get", "A::get"),
        ] {
            assert!(hit(container, name, asked).is_none(), "{container} {asked}");
        }
    }

    #[test]
    fn places_outside_the_source_are_left_out() {
        let at = |uri: &str| place(&item("", "x", uri, 0)["location"]);
        assert_eq!(
            at("file:///w/a%20b/c%2B.h"),
            Some(("a b/c+.h".to_owned(), 1))
        );
        for uri in [
            "file:///usr/include/stdio.h",
            "file:///w/../etc/passwd",
            "file:///w/%2E%2E/etc/passwd",
            "file:///w/.git/config",
            "file:///w//etc/passwd",
            "file:///w/a%0Ab",
            "file:///w/a%4",
            "file:///w/a%zz",
            "http://w/a",
        ] {
            assert_eq!(at(uri), None, "{uri}");
        }
        assert_eq!(uri("a b/c+.h"), "file:///w/a%20b/c%2B.h");
    }

    #[test]
    fn shows_a_symbol_with_its_uses_and_says_what_was_left_out() {
        let at = |n| ("m/a.cxx".to_owned(), n);
        let one = Found {
            name: "A::get".to_owned(),
            kind: "method",
            place: at(1),
            declared: [("m/a.hxx".to_owned(), 5)].into(),
            uses: Some((10..10 + MAX_USES as u64 + 3).map(at).collect()),
        };
        let other = Found {
            name: "B::get".to_owned(),
            place: at(2),
            declared: BTreeSet::new(),
            uses: None,
            ..one.clone()
        };
        let found = [one, other];
        let shown = plan(&found);
        assert_eq!(shown.len(), MAX_USES + 3);
        let lines: Vec<String> = shown.iter().map(|p| format!("code {}", p.1)).collect();
        let text = render(&found, &shown, &lines);
        assert!(
            text.starts_with(
                "A::get (method)\n  defined  m/a.cxx:1: code 1\n  declared m/a.hxx:5: code 5\n  63 use(s)\n    m/a.cxx:10: code 10\n"
            ),
            "{text}"
        );
        assert!(
            text.ends_with(
                "    [3 more not shown]\nB::get (method)\n  defined  m/a.cxx:2: code 2\n  uses not looked up: too many symbols share this name\n"
            ),
            "{text}"
        );
    }
}
