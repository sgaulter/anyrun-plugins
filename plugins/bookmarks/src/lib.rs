mod model;

use abi_stable::std_types::{ROption, RString, RVec};
use anyrun_plugin::{HandleResult, Match, PluginInfo, get_matches, handler, info, init};
use fuzzy_matcher::{FuzzyMatcher, skim::SkimMatcherV2};
use plugin_history::{History, match_id};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    command: Vec<String>,
    prefix: String,
    max_entries: usize,
    sources: Vec<Source>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
enum Source {
    Chrome(PathBuf),
    Firefox(PathBuf),
}

impl Default for Config {
    fn default() -> Self {
        Self {
            command: vec!["xdg-open".into()],
            prefix: ":b ".into(),
            max_entries: 10,
            sources: Vec::new(),
        }
    }
}

impl Config {
    fn opener_command(&self, destination: &str) -> Command {
        let mut command = Command::new(&self.command[0]);
        command.args(&self.command[1..]).arg(destination);
        command
    }
}

fn parse_config(text: &str) -> Result<Config, String> {
    let config: Config = ron::from_str(text).map_err(|error| error.to_string())?;
    if config
        .command
        .first()
        .is_none_or(|program| program.trim().is_empty())
    {
        return Err("command must contain an executable followed by optional arguments".into());
    }
    Ok(config)
}

struct State {
    config: Config,
    history: History,
    // Keep URL identities across queries; handlers must never resolve a row index.
    destinations: Mutex<HashMap<u64, String>>,
}

#[init]
fn init(config_dir: RString) -> State {
    let path = Path::new(config_dir.as_str()).join("bookmarks.ron");
    let config = match fs::read_to_string(&path) {
        Ok(text) => parse_config(&text).unwrap_or_else(|error| {
            eprintln!(
                "[bookmarks] {}: {error}; no sources enabled",
                path.display()
            );
            Config::default()
        }),
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[bookmarks] {}: {error}", path.display());
            }
            Config::default()
        }
    };
    State {
        config,
        history: History::new("bookmarks"),
        destinations: Mutex::new(HashMap::new()),
    }
}

#[info]
fn info() -> PluginInfo {
    PluginInfo {
        name: "Bookmarks".into(),
        icon: "user-bookmarks".into(),
    }
}

#[get_matches]
fn get_matches(input: RString, state: &State) -> RVec<Match> {
    let Some(query) = input.strip_prefix(&state.config.prefix) else {
        return RVec::new();
    };
    if state.config.max_entries == 0 {
        return RVec::new();
    }
    let mut bookmarks = Vec::new();
    for source in &state.config.sources {
        let (path, result) = match source {
            Source::Chrome(path) => (path, model::read_chrome(&plugin_history::expand_home(path))),
            Source::Firefox(path) => (
                path,
                model::read_firefox(&plugin_history::expand_home(path)),
            ),
        };
        match result {
            Ok(mut entries) => bookmarks.append(&mut entries),
            Err(error) => eprintln!("[bookmarks] {}: {error}", path.display()),
        }
    }
    let matcher = SkimMatcherV2::default().smart_case();
    let scores = state.history.scores();
    let entries = model::search(
        bookmarks,
        query.trim(),
        state.config.max_entries,
        &scores,
        |text, query| matcher.fuzzy_match(text, query),
    );
    let mut destinations = state.destinations.lock().unwrap_or_else(|e| e.into_inner());
    entries
        .into_iter()
        .filter_map(|entry| {
            let id = match_id(&entry.url);
            if destinations.get(&id).is_some_and(|url| url != &entry.url) {
                eprintln!("[bookmarks] URL identity collision; skipping {}", entry.url);
                return None;
            }
            destinations.insert(id, entry.url.clone());
            Some(Match {
                title: entry.title.into(),
                description: ROption::RSome(entry.url.into()),
                icon: ROption::RNone,
                use_pango: false,
                id: ROption::RSome(id),
            })
        })
        .collect()
}

#[handler]
fn handler(selection: Match, state: &State) -> HandleResult {
    let ROption::RSome(id) = selection.id else {
        return HandleResult::Refresh(false);
    };
    let url = state
        .destinations
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned();
    let Some(url) = url else {
        return HandleResult::Refresh(false);
    };
    match state.config.opener_command(&url).spawn() {
        Ok(mut child) => {
            state.history.record(&url);
            std::thread::spawn(move || match child.wait() {
                Ok(status) if status.success() => (),
                result => eprintln!("[bookmarks] Browser opener failed: {result:?}"),
            });
            HandleResult::Close
        }
        Err(error) => {
            eprintln!("[bookmarks] Cannot launch browser: {error}");
            HandleResult::Refresh(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_validation_and_literal_url_arguments() {
        for text in [r#"Config(command: [])"#, r#"Config(command: [" "])"#] {
            assert!(parse_config(text).is_err());
        }
        let default = parse_config("Config()").unwrap();
        let command = default.opener_command("https://example.org/");
        assert_eq!(command.get_program(), "xdg-open");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["https://example.org/"]
        );
        let custom = parse_config(
            r#"Config(command: ["firefox", "--new-tab", "--profile", "/tmp/browser profile"])"#,
        )
        .unwrap();
        let url = "https://example.org/?q=a b&x=$(echo test)";
        let command = custom.opener_command(url);
        assert_eq!(command.get_program(), "firefox");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["--new-tab", "--profile", "/tmp/browser profile", url]
        );
    }

    #[test]
    fn example_configuration_and_partial_defaults() {
        let config: Config = parse_config(include_str!("../../../examples/bookmarks.ron")).unwrap();
        assert!(matches!(config.sources[0], Source::Chrome(_)));
        assert!(matches!(config.sources[1], Source::Firefox(_)));
        let partial: Config = ron::from_str("Config(prefix: \"\")").unwrap();
        assert_eq!(partial.max_entries, 10);
        assert!(partial.sources.is_empty());
        assert!(ron::from_str::<Config>("Config(source: [])").is_err());
    }
}
