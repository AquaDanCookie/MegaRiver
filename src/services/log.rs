//! Debug log: the last 10,000 events. Entries describe what happened without account
//! names, addresses, paths or links, so the log can be shared in a bug report.

use crate::config::AppConfig;
use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

const LIMIT: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    App,
    Download,
    Upload,
    Proxy,
    Account,
    Stream,
    Automation,
}

impl Area {
    pub const ALL: [Self; 7] = [
        Self::App,
        Self::Download,
        Self::Upload,
        Self::Proxy,
        Self::Account,
        Self::Stream,
        Self::Automation,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::App => "App",
            Self::Download => "Download",
            Self::Upload => "Upload",
            Self::Proxy => "Proxy",
            Self::Account => "Account",
            Self::Stream => "Stream",
            Self::Automation => "Automation",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Event {
    pub time: String,
    pub area: Area,
    pub text: String,
}

impl Event {
    pub fn line(&self) -> String {
        format!("{}  {:<10}  {}", self.time, self.area.label(), self.text)
    }
}

#[derive(Default)]
pub struct DebugLog {
    recording: AtomicBool,
    to_file: AtomicBool,
    events: Mutex<VecDeque<Event>>,
    count: AtomicU64,
}

impl DebugLog {
    pub fn configure(&self, recording: bool, to_file: bool) {
        self.recording.store(recording, Ordering::Relaxed);
        self.to_file.store(to_file, Ordering::Relaxed);
    }

    pub fn add(&self, area: Area, text: impl Into<String>) {
        let (recording, to_file) = (
            self.recording.load(Ordering::Relaxed),
            self.to_file.load(Ordering::Relaxed),
        );
        if !recording && !to_file {
            return;
        }
        let event = Event {
            time: chrono::Local::now()
                .format("%Y-%m-%d %H:%M:%S%.3f")
                .to_string(),
            area,
            text: text.into(),
        };
        if to_file {
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(AppConfig::log_path());
            if let Ok(mut f) = file {
                let _ = writeln!(f, "{}", event.line());
            }
        }
        if recording {
            let mut events = self.events.lock().unwrap();
            if events.len() == LIMIT {
                events.pop_front();
            }
            events.push_back(event);
            self.count.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn clear(&self) {
        self.events.lock().unwrap().clear();
    }

    pub fn filtered(&self, area: Option<Area>, query: &str) -> Vec<Event> {
        let query = query.trim().to_lowercase();
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| area.is_none_or(|a| a == e.area))
            .filter(|e| query.is_empty() || e.text.to_lowercase().contains(&query))
            .cloned()
            .collect()
    }
}
