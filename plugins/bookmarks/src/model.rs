//! Browser file readers and ranking, independent of the launcher.
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use std::{collections::HashMap, fs::File, io::BufReader, path::Path, time::Duration};

#[derive(Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
}

#[derive(Deserialize)]
struct ChromeFile {
    roots: HashMap<String, ChromeNode>,
}

#[derive(Deserialize)]
struct ChromeNode {
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    children: Vec<ChromeNode>,
}

pub fn read_chrome(path: &Path) -> Result<Vec<Bookmark>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let chrome: ChromeFile =
        serde_json::from_reader(BufReader::new(file)).map_err(|e| e.to_string())?;
    fn visit(node: ChromeNode, output: &mut Vec<Bookmark>) {
        if let Some(url) = node.url {
            output.push(Bookmark {
                title: node.name,
                url,
            });
        }
        for child in node.children {
            visit(child, output);
        }
    }
    let mut output = Vec::new();
    for root in chrome.roots.into_values() {
        visit(root, &mut output);
    }
    Ok(output)
}

pub fn read_firefox(path: &Path) -> Result<Vec<Bookmark>, String> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    connection
        .busy_timeout(Duration::from_millis(100))
        .map_err(|e| e.to_string())?;
    let mut statement = connection
        .prepare(
            "SELECT COALESCE(NULLIF(b.title, ''), p.title, p.url), p.url
         FROM moz_bookmarks b JOIN moz_places p ON p.id = b.fk
         WHERE b.type = 1 AND p.url IS NOT NULL",
        )
        .map_err(|e| e.to_string())?;
    statement
        .query_map([], |row| {
            Ok(Bookmark {
                title: row.get(0)?,
                url: row.get(1)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

pub fn search(
    entries: Vec<Bookmark>,
    query: &str,
    limit: usize,
    history: &HashMap<String, f64>,
    score: impl Fn(&str, &str) -> Option<i64>,
) -> Vec<Bookmark> {
    let mut ranked: Vec<_> = entries
        .into_iter()
        .filter_map(|mut entry| {
            // Bookmarklets/internal browser URLs cannot be opened in a generic browser.
            if !(entry.url.starts_with("https://") || entry.url.starts_with("http://")) {
                return None;
            }
            if entry.title.trim().is_empty() {
                entry.title = entry.url.clone();
            }
            let rank = if query.is_empty() {
                Some(0)
            } else {
                score(&entry.title, query).max(score(&entry.url, query))
            }?;
            let usage = history.get(&entry.url).copied().unwrap_or(0.0);
            Some((entry, rank, usage))
        })
        .collect();
    ranked.sort_by(|(a, ar, af), (b, br, bf)| {
        br.cmp(ar)
            .then_with(|| bf.total_cmp(af))
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.url.cmp(&b.url))
    });
    let mut seen = std::collections::HashSet::new();
    ranked
        .into_iter()
        .filter_map(|(entry, _, _)| seen.insert(entry.url.clone()).then_some(entry))
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_chrome_folders_and_reloads() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Bookmarks");
        std::fs::write(&path, r#"{"roots":{"bookmark_bar":{"children":[{"name":"folder","children":[{"name":"Rust","url":"https://rust-lang.org"}]}]}}}"#).unwrap();
        assert_eq!(read_chrome(&path).unwrap()[0].title, "Rust");
        std::fs::write(&path, r#"{"roots":{}}"#).unwrap();
        assert!(read_chrome(&path).unwrap().is_empty());
        std::fs::write(&path, "invalid").unwrap();
        assert!(read_chrome(&path).is_err());
    }

    #[test]
    fn firefox_reads_committed_wal_without_including_history_or_folders() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("places.sqlite");
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("PRAGMA journal_mode=WAL;
            CREATE TABLE moz_places (id INTEGER PRIMARY KEY, title TEXT, url TEXT);
            CREATE TABLE moz_bookmarks (fk INTEGER, title TEXT, type INTEGER);
            INSERT INTO moz_places VALUES (1,'fallback','https://example.org'),(2,'history','https://history.org');
            INSERT INTO moz_bookmarks VALUES (1,NULL,1),(2,'folder',2);").unwrap();
        assert_eq!(
            read_firefox(&path).unwrap(),
            vec![Bookmark {
                title: "fallback".into(),
                url: "https://example.org".into()
            }]
        );
        writer
            .execute("UPDATE moz_bookmarks SET title='changed' WHERE fk=1", [])
            .unwrap();
        assert_eq!(read_firefox(&path).unwrap()[0].title, "changed");
        assert!(read_firefox(&directory.path().join("missing")).is_err());
        assert!(!directory.path().join("missing").exists());
    }

    #[test]
    fn fuzzy_quality_then_frecency_then_dedup_before_limit() {
        let entries = || {
            vec![
                Bookmark {
                    title: "A".into(),
                    url: "https://a".into(),
                },
                Bookmark {
                    title: "B".into(),
                    url: "https://b".into(),
                },
                Bookmark {
                    title: "B duplicate".into(),
                    url: "https://b".into(),
                },
                Bookmark {
                    title: "bad".into(),
                    url: "javascript:alert(1)".into(),
                },
            ]
        };
        let history = HashMap::from([("https://b".into(), 10.0)]);
        assert_eq!(
            search(entries(), "", 1, &history, |_, _| None)[0].url,
            "https://b"
        );
        let results = search(entries(), "query", 10, &history, |text, _| {
            Some(if text == "A" { 2 } else { 1 })
        });
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].url, "https://a");
        assert!(search(entries(), "missing", 10, &history, |_, _| None).is_empty());
    }
}
