//! Режим run — поиск и запуск исполняемых файлов из $PATH.
//!
//! Сканирует директории из переменной окружения PATH,
//! кэширует список исполняемых файлов, выполняет fuzzy-поиск.

use super::{plan_launch, spawn_monitored, LaunchErrors, SearchMode, SearchResult};
use crate::config::LauncherConfig as Config;
use fuzzy_matcher::skim::SkimMatcherV2;
use hiren_shared::AppEntry;
use std::collections::HashSet;

pub struct RunMode {
    executables: Vec<String>,
    matcher: SkimMatcherV2,
    is_initialized: bool,
}

impl Default for RunMode {
    fn default() -> Self {
        Self::new()
    }
}

impl RunMode {
    pub fn new() -> Self {
        Self {
            executables: Vec::new(),
            matcher: SkimMatcherV2::default(),
            is_initialized: false,
        }
    }

    /// Сканирует $PATH и собирает список исполняемых файлов.
    fn scan_path() -> Vec<String> {
        let path_var = std::env::var("PATH").unwrap_or_default();
        let mut seen = HashSet::new();
        let mut result = Vec::new();

        for dir in path_var.split(':') {
            if dir.is_empty() {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                        // Пропускаем файлы без права на исполнение
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            if let Ok(meta) = path.metadata() {
                                if meta.permissions().mode() & 0o111 == 0 {
                                    continue;
                                }
                            }
                        }
                        if seen.insert(name.to_string()) {
                            result.push(name.to_string());
                        }
                    }
                }
            }
        }

        result.sort();
        eprintln!(
            "[hiren-client] Run mode: scanned {} executables from $PATH",
            result.len()
        );
        result
    }
}

impl SearchMode for RunMode {
    fn init(&mut self, _config: &Config) {
        if !self.is_initialized {
            self.executables = Self::scan_path();
            self.is_initialized = true;
        }
    }

    fn search(&self, query: &str) -> SearchResult {
        let query = query.trim().to_lowercase();

        // The bridge applies history before limiting the list. In particular,
        // a short prefix can match hundreds of equally scored executables.
        let entries = self.executables.iter().filter_map(|name| {
            let score = if query.is_empty() {
                0
            } else {
                hiren_shared::search::name_score(&self.matcher, name, &query)?
            };
            let mut entry = AppEntry::run(name.clone(), name.clone(), name.clone());
            entry.score = score;
            Some(entry)
        }).collect();

        SearchResult::Entries(entries)
    }

    fn execute(&self, entry: &AppEntry, config: &Config) {
        if let Err(e) = self.execute_with(entry, config, &super::new_launch_errors()) {
            log::warn!("hiren: cannot launch {}: {e}", entry.name);
        }
    }

    fn execute_with(&self, entry: &AppEntry, _config: &Config, errors: &LaunchErrors) -> Result<(), String> {
        let plan = plan_launch(&entry.exec, None, None)?;
        spawn_monitored(&plan, &entry.name, errors)
    }
}
