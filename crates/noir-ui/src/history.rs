pub fn needs_more_for_scroll(scroll: Option<f32>, rows: usize, has_next: bool) -> bool {
    has_next && scroll.is_some_and(|offset| -offset + 900.0 > rows as f32 * 60.0)
}

pub struct History<T> {
    entries: Vec<T>,
    index: usize,
    limit: usize,
}
impl<T: Clone> History<T> {
    pub fn new(initial: T, limit: usize) -> Self {
        Self {
            entries: vec![initial],
            index: 0,
            limit: limit.max(1),
        }
    }
    pub fn visit(&mut self, entry: T) {
        self.entries.truncate(self.index + 1);
        self.entries.push(entry);
        if self.entries.len() > self.limit {
            self.entries.remove(0);
        }
        self.index = self.entries.len() - 1;
    }
    pub fn current_mut(&mut self) -> &mut T {
        &mut self.entries[self.index]
    }
    pub fn can_back(&self) -> bool {
        self.index > 0
    }
    pub fn can_forward(&self) -> bool {
        self.index + 1 < self.entries.len()
    }
    pub fn back(&mut self) -> Option<T> {
        self.index = self.index.checked_sub(1)?;
        Some(self.entries[self.index].clone())
    }
    pub fn forward(&mut self) -> Option<T> {
        if self.index + 1 >= self.entries.len() {
            return None;
        }
        self.index += 1;
        Some(self.entries[self.index].clone())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_waits_for_enough_rows_but_stops_at_end() {
        assert!(needs_more_for_scroll(Some(-3000.0), 40, true));
        assert!(!needs_more_for_scroll(Some(-3000.0), 80, true));
        assert!(!needs_more_for_scroll(Some(-3000.0), 40, false));
        assert!(!needs_more_for_scroll(None, 0, true));
    }

    #[test]
    fn navigation_restores_page_and_discards_forward_branch() {
        let mut history = History::new("collection", 3);
        history.visit("search");
        history.visit("playlist");
        assert_eq!(history.back(), Some("search"));
        assert_eq!(history.back(), Some("collection"));
        assert_eq!(history.back(), None);
        assert_eq!(history.forward(), Some("search"));
        history.visit("settings");
        assert_eq!(history.forward(), None);
        history.visit("album");
        assert_eq!(history.back(), Some("settings"));
        assert_eq!(history.back(), Some("search"));
        assert_eq!(history.back(), None);
    }
}
