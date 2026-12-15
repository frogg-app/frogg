//! Browser-style navigation history across tools, sessions, terminals and project views:
//! Alt+Left / Alt+Right and mouse buttons 4 / 5 step back and forward (`shell::nav_history`).

use leptos::prelude::*;

use super::ui::{SessionsPane, Tool};

/// A back/forward stack. `push` drops any forward entries, like a browser opening a new page.
#[derive(Debug, Clone)]
pub struct History<T> {
    entries: Vec<T>,
    at: usize,
    cap: usize,
}

impl<T: Clone + PartialEq> History<T> {
    pub fn new(cap: usize) -> Self {
        Self {
            entries: Vec::new(),
            at: 0,
            cap: cap.max(1),
        }
    }

    pub fn current(&self) -> Option<&T> {
        self.entries.get(self.at)
    }

    /// Records `entry` as the new current page. A repeat of the current page is a no-op, so
    /// restoring an entry (which the watcher then sees) never truncates the forward stack.
    pub fn push(&mut self, entry: T) {
        if self.current() == Some(&entry) {
            return;
        }
        if !self.entries.is_empty() {
            self.entries.truncate(self.at + 1);
        }
        self.entries.push(entry);
        if self.entries.len() > self.cap {
            let over = self.entries.len() - self.cap;
            self.entries.drain(..over);
        }
        self.at = self.entries.len() - 1;
    }

    pub fn can_back(&self) -> bool {
        self.at > 0
    }

    pub fn can_forward(&self) -> bool {
        self.at + 1 < self.entries.len()
    }

    pub fn back(&mut self) -> Option<T> {
        if !self.can_back() {
            return None;
        }
        self.at -= 1;
        self.current().cloned()
    }

    pub fn forward(&mut self) -> Option<T> {
        if !self.can_forward() {
            return None;
        }
        self.at += 1;
        self.current().cloned()
    }
}

/// Everything that decides which page the shell shows.
#[derive(Debug, Clone, PartialEq)]
pub struct NavSnap {
    pub tool: Tool,
    pub selected: Option<String>,
    pub terminal_id: Option<String>,
    pub sessions_pane: SessionsPane,
    pub project_view: Option<String>,
    pub scope: String,
    pub diff_path: Option<String>,
    pub file_path: Option<String>,
    pub settings_page: Option<String>,
    pub inbox_id: Option<String>,
    pub open_run: Option<String>,
}

/// The current page (reactive).
pub fn capture() -> NavSnap {
    let ui = super::get().ui;
    NavSnap {
        tool: ui.tool.get(),
        selected: ui.selected.get(),
        terminal_id: ui.terminal_id.get(),
        sessions_pane: ui.sessions_pane.get(),
        project_view: ui.project_view.get(),
        scope: super::sessions::get().scope.get(),
        diff_path: ui.diff_path.get(),
        file_path: ui.file_path.get(),
        settings_page: ui.settings_page.get(),
        inbox_id: ui.inbox_id.get(),
        open_run: ui.open_run.get(),
    }
}

fn apply(s: NavSnap) {
    let ui = super::get().ui;
    let scope = super::sessions::get().scope;
    if scope.get_untracked() != s.scope {
        scope.set(s.scope);
    }
    ui.tool.set(s.tool);
    ui.selected.set(s.selected);
    ui.terminal_id.set(s.terminal_id);
    ui.sessions_pane.set(s.sessions_pane);
    ui.project_view.set(s.project_view);
    ui.diff_path.set(s.diff_path);
    ui.file_path.set(s.file_path);
    ui.settings_page.set(s.settings_page);
    ui.inbox_id.set(s.inbox_id);
    ui.open_run.set(s.open_run);
    ui.list_open.set(false);
}

thread_local! {
    static HISTORY: std::cell::RefCell<History<NavSnap>> = std::cell::RefCell::new(History::new(100));
}

/// Records every page change for the life of the app.
pub fn install() {
    let snap = Memo::new(move |_| capture());
    Effect::new(move |_| {
        let s = snap.get();
        HISTORY.with(|h| h.borrow_mut().push(s));
    });
}

/// Steps back (`forward == false`) or forward. Returns whether it moved.
pub fn go(forward: bool) -> bool {
    let next = HISTORY.with(|h| {
        let mut h = h.borrow_mut();
        if forward {
            h.forward()
        } else {
            h.back()
        }
    });
    match next {
        Some(s) => {
            apply(s);
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::History;

    #[test]
    fn back_and_forward() {
        let mut h = History::new(10);
        h.push("a");
        h.push("b");
        h.push("c");
        assert_eq!(h.back(), Some("b"));
        assert_eq!(h.back(), Some("a"));
        assert_eq!(h.back(), None);
        assert_eq!(h.forward(), Some("b"));
        assert_eq!(h.forward(), Some("c"));
        assert_eq!(h.forward(), None);
    }

    #[test]
    fn new_page_truncates_forward() {
        let mut h = History::new(10);
        h.push("a");
        h.push("b");
        h.push("c");
        h.back();
        h.back();
        h.push("d");
        assert!(!h.can_forward());
        assert_eq!(h.back(), Some("a"));
        assert_eq!(h.forward(), Some("d"));
    }

    #[test]
    fn repeat_of_current_is_ignored() {
        let mut h = History::new(10);
        h.push("a");
        h.push("b");
        h.back();
        // The watcher sees the restored page: it must not drop "b".
        h.push("a");
        assert_eq!(h.forward(), Some("b"));
        h.push("b");
        assert_eq!(h.back(), Some("a"));
    }

    #[test]
    fn caps_oldest() {
        let mut h = History::new(2);
        h.push(1);
        h.push(2);
        h.push(3);
        assert_eq!(h.back(), Some(2));
        assert_eq!(h.back(), None);
    }
}
