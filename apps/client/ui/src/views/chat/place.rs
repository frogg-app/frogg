//! Where the reader was in a chat, kept while a file its link opened covers it (the chat unmounts),
//! so closing the file puts them back there and not at the end.

use std::cell::RefCell;

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub agent: String,
    /// The sub-work item whose details were open.
    pub detail: Option<String>,
    /// Scrolled away from the end: the oldest row rendered, and the scroll offset from it.
    pub scroll: Option<(u64, i32)>,
}

thread_local! {
    static LAST: RefCell<Option<Place>> = const { RefCell::new(None) };
    static RESUME: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// A chat is closing.
pub fn save(place: Place) {
    LAST.with(|l| *l.borrow_mut() = Some(place));
}

/// The next chat to open, when it is `agent`'s, goes back to where it was left.
pub fn resume(agent: &str) {
    RESUME.with(|r| *r.borrow_mut() = Some(agent.to_owned()));
}

/// The place a chat that is opening goes back to, if it was asked to. Asked once.
pub fn take(agent: &str) -> Option<Place> {
    let wanted = RESUME.with(|r| r.borrow_mut().take());
    let last = LAST.with(|l| l.borrow_mut().take());
    last.filter(|p| p.agent == agent && wanted.as_deref() == Some(agent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_resumed_chat_gets_its_place_once() {
        let place = Place {
            agent: "a".into(),
            detail: None,
            scroll: Some((3, 120)),
        };
        save(place.clone());
        assert_eq!(take("a"), None);
        save(place.clone());
        resume("a");
        assert_eq!(take("b"), None);
        save(place.clone());
        resume("a");
        assert_eq!(take("a"), Some(place));
        assert_eq!(take("a"), None);
    }
}
