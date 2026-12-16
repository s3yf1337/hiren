//! Bridge between launcher modes (search) and ObservableState.
//!
//! Единая точка, где результаты поиска попадают в [`LauncherState`]:
//! - `loading` выставляется до поиска и сбрасывается после;
//! - ошибки источников (`SearchResult::Error`, в первую очередь
//!   недоступный демон IPC) попадают в `LauncherState.error`, который
//!   темы показывают через binding `launcher.error`;
//! - успешный поиск очищает прошлую ошибку.

use crate::config::LauncherConfig;
use crate::freq::FreqHistory;
use crate::launcher::ObservableState;
use crate::modes::{self, SearchMode, SearchResult};
use hiren_shared::{AppEntry, AppMode};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

// Hide a redundant PATH row only when both rows launch the same command.
// Keep terminal launches, wrappers, arguments and different desktop actions.
fn same_command(app: &AppEntry, command: &str) -> bool {
    if app.terminal || !app.name.eq_ignore_ascii_case(command) {
        return false;
    }
    if app.exec == command {
        return true;
    }
    let exe = Path::new(&app.exec);
    if !exe.is_absolute() || exe.file_name() != Some(command.as_ref()) {
        return false;
    }
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(command))
        .find(|path| path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
        .is_some_and(|path| path.canonicalize().is_ok_and(|p| Some(p) == exe.canonicalize().ok()))
}

pub struct SearchBridge {
    pub sources: HashMap<AppMode, Box<dyn SearchMode>>,
    freq: FreqHistory,
    weight: f64,
}

impl SearchBridge {
    pub fn new(config: &LauncherConfig) -> Self {
        let mut sources: HashMap<AppMode, Box<dyn SearchMode>> = HashMap::new();
        for mode in config.active_modes() {
            let mut inst = modes::create_mode(mode);
            inst.init(config);
            sources.insert(mode, inst);
        }
        let freq = FreqHistory::load();
        Self { sources, freq, weight: config.freq_weight }
    }

    pub fn search(&self, query: &str, state: &Rc<ObservableState>) {
        let raw_query = query;
        let query = query.trim();

        // Поиск синхронный, но состояние должно проходить через «loading»
        // снимок: темы могут показать спиннер/скрыть список.
        state.update(|s| {
            if s.query != raw_query {
                s.selected_index = 0;
            }
            s.query = raw_query.to_string();
            s.loading = true;
            s.error = None;
        });

        let mut calc_results = Vec::new();
        let mut window_results = Vec::new();
        let mut other = Vec::new();
        let mut errors: Vec<String> = Vec::new();

        if let Some(calc) = self.sources.get(&AppMode::Calc) {
            match calc.search(query) {
                SearchResult::Entries(entries) => {
                    for e in entries {
                        // Calc-режим возвращает подсказки как обычные записи;
                        // в общий список они не идут (только результаты).
                        if !e.name.starts_with("Error") && !e.name.contains("Enter a math") {
                            calc_results.push(e);
                        }
                    }
                }
                SearchResult::Error(e) => errors.push(format!("calc: {e}")),
            }
        }

        if let Some(d) = self.sources.get(&AppMode::Drun) {
            match d.search(query) {
                SearchResult::Entries(entries) => {
                    let mut seen = HashSet::new();
                    other.extend(entries.into_iter().filter(|app| {
                        seen.insert((app.name.clone(), app.exec.clone(), app.terminal))
                    }));
                }
                SearchResult::Error(e) => errors.push(format!("applications: {e}")),
            }
        }

        if let Some(r) = self.sources.get(&AppMode::Run) {
            match r.search(query) {
                SearchResult::Entries(mut entries) => {
                    let mut by_name: HashMap<String, Vec<&AppEntry>> = HashMap::new();
                    for app in &other {
                        by_name.entry(app.name.to_ascii_lowercase()).or_default().push(app);
                    }
                    entries.retain(|run| {
                        !by_name.get(&run.exec.to_ascii_lowercase()).is_some_and(|apps| {
                            apps.iter().any(|app| same_command(app, &run.exec))
                        })
                    });
                    other.extend(entries);
                }
                SearchResult::Error(e) => errors.push(format!("run: {e}")),
            }
        }

        if let Some(w) = self.sources.get(&AppMode::Window) {
            match w.search(query) {
                SearchResult::Entries(entries) => window_results.extend(entries),
                SearchResult::Error(e) => errors.push(format!("windows: {e}")),
            }
        }

        if query.is_empty() {
            let (freqs, mut rest) = self.freq.partition_by_freq(other);
            rest.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            other = freqs;
            other.extend(rest);
        } else {
            other.extend(std::mem::take(&mut window_results));
            other = self.freq.sort_by_frecency(other, self.weight);
        }

        // Limit only the PATH source, after ranking and removing duplicates.
        let mut commands = 0;
        other.retain(|entry| {
            if entry.mode != AppMode::Run {
                return true;
            }
            commands += 1;
            commands <= 50
        });

        let mut all = calc_results;
        all.extend(window_results);
        all.extend(other);

        let error = if errors.is_empty() {
            None
        } else {
            Some(errors.join("; "))
        };
        state.update(|s| {
            s.set_results(all);
            s.loading = false;
            s.error = error;
        });
    }

    pub fn record_launch(&mut self, entry: &AppEntry) {
        self.freq.record_launch(&entry.exec);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::LauncherConfig as Config;
    use crate::launcher::LauncherState;
    use std::cell::RefCell;

    /// Снимки подписчика: (loading, error).
    type Snapshots = Rc<RefCell<Vec<(bool, Option<String>)>>>;

    /// Фейковый источник: фиксированные результаты или ошибка.
    struct FakeMode {
        entries: Vec<AppEntry>,
        error: Option<String>,
    }

    impl SearchMode for FakeMode {
        fn search(&self, _query: &str) -> SearchResult {
            match &self.error {
                Some(error) => SearchResult::Error(error.clone()),
                None => SearchResult::Entries(self.entries.clone()),
            }
        }

        fn execute(&self, _entry: &AppEntry, _config: &Config) {}
    }

    fn bridge(sources: Vec<(AppMode, FakeMode)>) -> SearchBridge {
        SearchBridge {
            sources: sources
                .into_iter()
                .map(|(mode, source)| (mode, Box::new(source) as Box<dyn SearchMode>))
                .collect(),
            freq: FreqHistory::default(),
            weight: 0.8,
        }
    }

    fn entry(id: &str, name: &str) -> AppEntry {
        AppEntry::run(id.to_string(), name.to_string(), format!("/usr/bin/{id}"))
    }

    #[test]
    fn mode_error_is_surfaced_in_state() {
        let state = ObservableState::new(LauncherState::new());
        let bridge = bridge(vec![(
            AppMode::Drun,
            FakeMode {
                entries: Vec::new(),
                error: Some("daemon unavailable".into()),
            },
        )]);

        bridge.search("fire", &state);
        let snapshot = state.get();
        assert_eq!(snapshot.query, "fire");
        assert!(!snapshot.loading, "loading must be reset after synchronous search");
        let error = snapshot.error.expect("error must be surfaced");
        assert!(
            error.contains("daemon unavailable"),
            "unexpected error text: {error}"
        );
        assert!(snapshot.results.is_empty());
    }

    #[test]
    fn successful_search_clears_previous_error() {
        let state = ObservableState::new(LauncherState::new());
        state.update(|s| s.error = Some("old error".into()));

        let bridge = bridge(vec![(
            AppMode::Drun,
            FakeMode {
                entries: vec![entry("firefox", "Firefox")],
                error: None,
            },
        )]);

        bridge.search("fire", &state);
        let snapshot = state.get();
        assert_eq!(snapshot.error, None);
        assert_eq!(snapshot.results.len(), 1);
        assert_eq!(snapshot.results[0].id, "firefox");
        assert!(!snapshot.loading);
    }

    #[test]
    fn loading_true_is_observable_before_results_arrive() {
        let state = ObservableState::new(LauncherState::new());
        let seen: Snapshots = Rc::new(RefCell::new(Vec::new()));
        {
            let seen = seen.clone();
            state.subscribe(move |snapshot| {
                seen.borrow_mut().push((snapshot.loading, snapshot.error.clone()));
            });
        }
        let bridge = bridge(vec![(
            AppMode::Drun,
            FakeMode {
                entries: vec![entry("x", "X")],
                error: None,
            },
        )]);

        bridge.search("x", &state);
        let seen = seen.borrow();
        assert_eq!(seen.first(), Some(&(true, None)), "loading=true first");
        assert_eq!(seen.last(), Some(&(false, None)), "loading=false after results");
    }

    #[test]
    fn errors_from_multiple_modes_are_combined() {
        let state = ObservableState::new(LauncherState::new());
        let bridge = bridge(vec![
            (
                AppMode::Drun,
                FakeMode {
                    entries: Vec::new(),
                    error: Some("daemon down".into()),
                },
            ),
            (
                AppMode::Window,
                FakeMode {
                    entries: Vec::new(),
                    error: Some("wmctrl missing".into()),
                },
            ),
        ]);

        bridge.search("x", &state);
        let error = state.get().error.expect("error");
        assert!(error.contains("daemon down"), "error: {error}");
        assert!(error.contains("wmctrl missing"), "error: {error}");
    }

    #[test]
    fn frequent_command_beyond_first_fifty_is_visible_on_start_and_prefix() {
        let state = ObservableState::new(LauncherState::new());
        let mut entries: Vec<_> = (0..100).map(|i| entry(&format!("v{i}"), "v")).collect();
        entries.push(entry("vesktop", "vesktop"));
        let mut bridge = bridge(vec![(AppMode::Run, FakeMode { entries, error: None })]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        std::fs::write(&path, r#"{"/usr/bin/vesktop":68}"#).unwrap();
        bridge.freq = FreqHistory::load_from_path(&path);
        for query in ["", "v"] {
            bridge.search(query, &state);
            let results = state.get().results;
            assert_eq!(results.len(), 50);
            assert_eq!(results[0].name, "vesktop");
        }
    }

    #[test]
    fn duplicate_commands_collapse_but_distinct_launches_survive() {
        let state = ObservableState::new(LauncherState::new());
        let mut app = entry("a", "Steam");
        app.exec = "steam".into();
        let mut proxy = app.clone();
        proxy.exec = "env PROXY=1 steam".into();
        let bridge = bridge(vec![
            (AppMode::Drun, FakeMode { entries: vec![app.clone(), app.clone(), proxy.clone()], error: None }),
            (AppMode::Run, FakeMode { entries: vec![AppEntry::run("steam".into(), "steam".into(), "steam".into())], error: None }),
        ]);
        bridge.search("steam", &state);
        assert_eq!(state.get().results, vec![app, proxy]);
    }

    #[test]
    fn changed_query_selects_best_result_and_preserves_input_spaces() {
        let state = ObservableState::new(LauncherState::new());
        let bridge = bridge(vec![(AppMode::Drun, FakeMode {
            entries: vec![entry("a", "Alpha"), entry("b", "Alpine")],
            error: None,
        })]);
        bridge.search("a", &state);
        state.update(|s| s.select(1));
        bridge.search("al ", &state);
        assert_eq!(state.get().selected_index, 0);
        assert_eq!(state.get().query, "al ");
    }

    #[test]
    fn empty_query_keeps_deterministic_name_order() {
        let state = ObservableState::new(LauncherState::new());
        let bridge = bridge(vec![(
            AppMode::Drun,
            FakeMode {
                entries: vec![entry("b", "Beta"), entry("a", "Alpha")],
                error: None,
            },
        )]);

        bridge.search("", &state);
        let names: Vec<String> = state.get().results.iter().map(|e| e.name.clone()).collect();
        assert_eq!(names, vec!["Alpha", "Beta"]);
    }

    #[test]
    fn calc_entries_do_not_leak_into_results_as_errors() {
        let state = ObservableState::new(LauncherState::new());
        let bridge = bridge(vec![(
            AppMode::Calc,
            FakeMode {
                entries: vec![
                    entry("calc", "1+1 = 2"),
                    AppEntry::calc_error("bad expression".into()),
                ],
                error: None,
            },
        )]);

        bridge.search("1+1", &state);
        let results = state.get().results;
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "1+1 = 2");
    }
}
