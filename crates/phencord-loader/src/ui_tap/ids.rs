use std::cell::RefCell;
use std::collections::HashSet;

use super::raw::{ElementId, IdPath};

const MAX_SEEN: usize = 8192;

thread_local! {
    static SEEN: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

pub(super) struct Entry<'a> {
    pub(super) id: Option<ElementId<'a>>,
    pub(super) automation: Option<&'a str>,
    pub(super) label: Option<&'a str>,
    pub(super) path: Vec<&'a str>,
}

impl Entry<'_> {
    fn is_named(&self) -> bool {
        self.id.is_some() || self.automation.is_some() || self.label.is_some()
    }

    fn key(&self) -> String {
        format!(
            "{}|{}|{}|{}",
            self.id.map_or("", |i| i.name),
            self.automation.unwrap_or(""),
            self.label.unwrap_or(""),
            self.path.join(">")
        )
    }

    fn line(&self) -> String {
        let id = match self.id {
            Some(ElementId {
                name,
                number: Some(number),
            }) => format!("{name}#{number}"),
            Some(ElementId { name, number: None }) => name.to_owned(),
            None => "-".to_owned(),
        };
        format!(
            "ui_tap id: id={id} automation={} label={} path={}",
            self.automation.unwrap_or("-"),
            self.label.unwrap_or("-"),
            self.path.join(">")
        )
    }
}

fn record_into(seen: &mut HashSet<String>, entry: &Entry<'_>) -> Option<String> {
    if !entry.is_named() || seen.len() >= MAX_SEEN || !seen.insert(entry.key()) {
        return None;
    }
    Some(entry.line())
}

pub(super) fn record(
    id: Option<ElementId<'_>>,
    automation: Option<&str>,
    label: Option<&str>,
    path: Option<IdPath>,
) {
    let line = SEEN.with_borrow_mut(|seen| {
        let names = path
            .into_iter()
            .flat_map(|p| (0..p.len()).map(move |i| unsafe { p.get(i) }))
            .map(|id| id.map_or("?", |i| i.name))
            .collect();
        record_into(
            seen,
            &Entry {
                id,
                automation,
                label,
                path: names,
            },
        )
    });
    if let Some(line) = line {
        log::info!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry<'a>(name: Option<&'a str>, number: Option<u64>, path: &[&'a str]) -> Entry<'a> {
        Entry {
            id: name.map(|name| ElementId { name, number }),
            automation: None,
            label: None,
            path: path.to_vec(),
        }
    }

    #[test]
    fn logs_each_distinct_element_once() {
        let mut seen = HashSet::new();
        let pins = entry(Some("tb-pins"), None, &["workspace", "tb-pins"]);
        assert_eq!(
            record_into(&mut seen, &pins).as_deref(),
            Some("ui_tap id: id=tb-pins automation=- label=- path=workspace>tb-pins")
        );
        assert_eq!(record_into(&mut seen, &pins), None);
    }

    #[test]
    fn numbered_ids_share_one_entry() {
        let mut seen = HashSet::new();
        let first = entry(Some("msg"), Some(1), &["workspace", "msg"]);
        let second = entry(Some("msg"), Some(2), &["workspace", "msg"]);
        assert_eq!(
            record_into(&mut seen, &first).as_deref(),
            Some("ui_tap id: id=msg#1 automation=- label=- path=workspace>msg")
        );
        assert_eq!(record_into(&mut seen, &second), None);
    }

    #[test]
    fn same_id_under_another_parent_is_new() {
        let mut seen = HashSet::new();
        assert!(record_into(&mut seen, &entry(Some("icon"), None, &["a", "icon"])).is_some());
        assert!(record_into(&mut seen, &entry(Some("icon"), None, &["b", "icon"])).is_some());
    }

    #[test]
    fn skips_unnamed_elements() {
        let mut seen = HashSet::new();
        assert_eq!(record_into(&mut seen, &entry(None, None, &["a"])), None);
    }

    #[test]
    fn reports_automation_ids_and_labels() {
        let mut seen = HashSet::new();
        let tagged = Entry {
            id: None,
            automation: Some("chat-composer"),
            label: Some("Message Actions"),
            path: Vec::new(),
        };
        assert_eq!(
            record_into(&mut seen, &tagged).as_deref(),
            Some("ui_tap id: id=- automation=chat-composer label=Message Actions path=")
        );
    }

    #[test]
    fn stops_remembering_at_the_cap() {
        let mut seen: HashSet<String> = (0..MAX_SEEN).map(|n| n.to_string()).collect();
        assert_eq!(
            record_into(&mut seen, &entry(Some("late"), None, &[])),
            None
        );
    }
}
