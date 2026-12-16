pub enum Work<T> {
    View {
        revision: u64,
        request: T,
        reconnect: bool,
    },
    Sidebar(bool),
    ReducedMotion(bool),
}

pub struct Pending<T> {
    view: Option<(u64, T, bool)>,
    sidebar: Option<bool>,
    reduced_motion: Option<bool>,
}

impl<T> Default for Pending<T> {
    fn default() -> Self {
        Self {
            view: None,
            sidebar: None,
            reduced_motion: None,
        }
    }
}

impl<T> Pending<T> {
    pub fn put(&mut self, work: Work<T>) {
        match work {
            Work::View {
                revision,
                request,
                reconnect,
            } => self.view = Some((revision, request, reconnect)),
            Work::Sidebar(collapsed) => self.sidebar = Some(collapsed),
            Work::ReducedMotion(enabled) => self.reduced_motion = Some(enabled),
        }
    }
    pub fn pop(&mut self) -> Option<Work<T>> {
        if let Some(collapsed) = self.sidebar.take() {
            return Some(Work::Sidebar(collapsed));
        }
        if let Some(enabled) = self.reduced_motion.take() {
            return Some(Work::ReducedMotion(enabled));
        }
        self.view
            .take()
            .map(|(revision, request, reconnect)| Work::View {
                revision,
                request,
                reconnect,
            })
    }
}

pub fn response_is_current(response: u64, current: u64) -> bool {
    response == current
}
pub fn should_start_core(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
    )
}

pub struct PageBuffer<T> {
    pub items: Vec<T>,
    pub next: Option<u32>,
    pub loading: bool,
    pub failed: bool,
}

impl<T> Default for PageBuffer<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            next: None,
            loading: false,
            failed: false,
        }
    }
}

impl<T> PageBuffer<T> {
    pub fn replace(&mut self, items: Vec<T>, next: Option<u32>) {
        self.items = items;
        self.next = next;
        self.loading = false;
        self.failed = false;
    }

    pub fn begin(&mut self, automatic: bool) -> Option<u32> {
        if self.loading || (automatic && self.failed) {
            return None;
        }
        let next = self.next?;
        self.loading = true;
        self.failed = false;
        Some(next)
    }

    pub fn finish(&mut self, result: Result<(Vec<T>, Option<u32>), ()>) {
        self.loading = false;
        match result {
            Ok((items, next)) if !(next.is_some() && (next <= self.next || items.is_empty())) => {
                self.items.extend(items);
                self.next = next;
                self.failed = false;
            }
            _ => self.failed = true,
        }
    }
}
pub fn format_duration(milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[derive(Default)]
pub struct Selection {
    pub rows: std::collections::BTreeSet<usize>,
    anchor: Option<usize>,
}
impl Selection {
    pub fn clear(&mut self) {
        self.rows.clear();
        self.anchor = None;
    }
    pub fn all(&mut self, len: usize) {
        self.rows = (0..len).collect();
        self.anchor = (len > 0).then_some(0);
    }
    pub fn click(&mut self, index: usize, len: usize, control: bool, shift: bool) {
        if index >= len {
            return;
        }
        if shift {
            let anchor = *self.anchor.get_or_insert(index);
            if !control {
                self.rows.clear();
            }
            self.rows.extend(anchor.min(index)..=anchor.max(index));
        } else {
            self.anchor = Some(index);
            if !control {
                self.rows.clear();
            }
            if !self.rows.insert(index) {
                self.rows.remove(&index);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_preferences_coalesce_without_overwriting_each_other() {
        let mut pending = Pending::default();
        pending.put(Work::ReducedMotion(true));
        pending.put(Work::Sidebar(true));
        pending.put(Work::ReducedMotion(false));
        pending.put(Work::View {
            revision: 1,
            request: 7,
            reconnect: false,
        });
        assert!(matches!(pending.pop(), Some(Work::Sidebar(true))));
        assert!(matches!(pending.pop(), Some(Work::ReducedMotion(false))));
        assert!(matches!(pending.pop(), Some(Work::View { request: 7, .. })));
        assert!(pending.pop().is_none());
    }

    #[test]
    fn selection_supports_toggle_range_union_and_all_with_occurrence_indices() {
        let mut selection = Selection::default();
        selection.click(2, 6, false, false);
        assert_eq!(selection.rows.iter().copied().collect::<Vec<_>>(), [2]);
        selection.click(4, 6, false, true);
        assert_eq!(
            selection.rows.iter().copied().collect::<Vec<_>>(),
            [2, 3, 4]
        );
        selection.click(0, 6, true, true);
        assert_eq!(
            selection.rows.iter().copied().collect::<Vec<_>>(),
            [0, 1, 2, 3, 4]
        );
        selection.click(3, 6, true, false);
        assert!(!selection.rows.contains(&3));
        selection.click(5, 6, true, false);
        assert!(selection.rows.contains(&5));
        selection.all(6);
        assert_eq!(selection.rows.len(), 6);
        selection.clear();
        assert!(selection.rows.is_empty());
        selection.click(4, 6, false, true);
        assert_eq!(selection.rows.iter().copied().collect::<Vec<_>>(), [4]);
        selection.click(9, 6, false, false);
        assert_eq!(selection.rows.iter().copied().collect::<Vec<_>>(), [4]);
        selection.all(0);
        assert!(selection.rows.is_empty());
    }

    #[test]
    fn pages_append_in_order_and_retry_only_on_request() {
        let mut pages = PageBuffer::default();
        pages.replace(vec![1, 2], Some(40));
        assert_eq!(pages.begin(true), Some(40));
        assert_eq!(pages.begin(true), None);
        pages.finish(Err(()));
        assert_eq!(pages.items, [1, 2]);
        assert_eq!(pages.next, Some(40));
        assert_eq!(pages.begin(true), None);
        assert_eq!(pages.begin(false), Some(40));
        pages.finish(Ok((vec![3, 4], None)));
        assert_eq!(pages.items, [1, 2, 3, 4]);
        assert_eq!(pages.begin(true), None);
    }

    #[test]
    fn stale_page_does_not_change_new_view() {
        let mut pages = PageBuffer::default();
        pages.replace(vec![1], Some(40));
        assert_eq!(pages.begin(true), Some(40));
        pages.replace(vec![9], Some(20));
        if response_is_current(1, 2) {
            pages.finish(Ok((vec![2], None)));
        }
        assert_eq!(pages.items, [9]);
        assert_eq!(pages.next, Some(20));
        assert!(!pages.loading);
    }

    #[test]
    fn nonadvancing_or_empty_page_does_not_loop() {
        let mut pages = PageBuffer::default();
        pages.replace(vec![1], Some(40));
        assert_eq!(pages.begin(true), Some(40));
        pages.finish(Ok((vec![2], Some(40))));
        assert!(pages.failed);
        assert_eq!(pages.items, [1]);
        assert_eq!(pages.begin(true), None);
        assert_eq!(pages.begin(false), Some(40));
        pages.finish(Ok((vec![], Some(80))));
        assert!(pages.failed);
        assert_eq!(pages.items, [1]);
    }

    #[test]
    fn restart_core_only_for_absent_listener() {
        use std::io::ErrorKind;
        assert!(should_start_core(ErrorKind::NotFound));
        assert!(should_start_core(ErrorKind::ConnectionRefused));
        assert!(!should_start_core(ErrorKind::TimedOut));
        assert!(!should_start_core(ErrorKind::PermissionDenied));
        assert!(!should_start_core(ErrorKind::BrokenPipe));
    }

    #[test]
    fn reconnect_is_kept_with_latest_view_request() {
        let mut pending = Pending::default();
        pending.put(Work::View {
            revision: 1,
            request: "collection",
            reconnect: true,
        });
        assert!(matches!(
            pending.pop(),
            Some(Work::View {
                revision: 1,
                reconnect: true,
                ..
            })
        ));
    }

    #[test]
    fn pending_requests_keep_latest_view_and_sidebar_setting() {
        let mut pending = Pending::default();
        pending.put(Work::View {
            revision: 1,
            request: "old search",
            reconnect: false,
        });
        pending.put(Work::Sidebar(false));
        pending.put(Work::View {
            revision: 2,
            request: "new search",
            reconnect: false,
        });
        pending.put(Work::Sidebar(true));
        assert!(matches!(pending.pop(), Some(Work::Sidebar(true))));
        assert!(matches!(
            pending.pop(),
            Some(Work::View {
                revision: 2,
                request: "new search",
                ..
            })
        ));
        assert!(pending.pop().is_none());
    }

    #[test]
    fn response_from_previous_search_is_rejected_even_during_debounce() {
        assert!(!response_is_current(4, 5));
        assert!(response_is_current(5, 5));
    }

    #[test]
    fn duration_is_minutes_and_zero_padded_seconds() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(215_900), "3:35");
        assert_eq!(format_duration(3_661_000), "61:01");
    }
}
