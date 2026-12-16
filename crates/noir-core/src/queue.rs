use noir_domain::PlaybackState;

pub(crate) fn adjacent(playback: &PlaybackState, forward: bool) -> Option<usize> {
    let current = playback.queue_index?;
    if current >= playback.queue.len() {
        return None;
    }
    if playback.repeat == noir_domain::RepeatMode::All && !playback.wave_active {
        if forward && current + 1 == playback.queue.len() {
            return Some(0);
        }
        if !forward && current == 0 {
            return Some(playback.queue.len() - 1);
        }
    }
    let index = if forward {
        current.checked_add(1)?
    } else {
        current.checked_sub(1)?
    };
    (index < playback.queue.len()).then_some(index)
}

pub(crate) fn after_end(playback: &PlaybackState) -> Option<usize> {
    if !playback.wave_active && playback.repeat == noir_domain::RepeatMode::One {
        playback.queue_index.filter(|i| *i < playback.queue.len())
    } else {
        adjacent(playback, true)
    }
}

pub(crate) fn shuffle_upcoming(state: &mut PlaybackState) -> Result<(), &'static str> {
    let index = state.queue_index.ok_or("Очередь пуста.")?;
    if state.wave_active || index.saturating_add(2) >= state.queue.len() {
        return Err("Для перемешивания нужны два следующих трека.");
    }
    fastrand::shuffle(&mut state.queue[index + 1..]);
    state.queue_added.clear();
    state.queue_revision = fastrand::u64(1..);
    Ok(())
}

pub(crate) fn edit(
    state: &mut PlaybackState,
    revision: u64,
    edit: noir_domain::QueueEdit,
) -> Result<(), &'static str> {
    use noir_domain::QueueEdit::*;
    if state.queue.is_empty()
        && revision == 0
        && let AddMany { ids } = &edit
    {
        if ids.is_empty() || ids.len() > 1000 {
            return Err("Выберите от 1 до 1000 треков.");
        }
        state.queue = ids.clone();
        state.queue_index = Some(0);
        state.queue_revision = fastrand::u64(1..);
        state.status = noir_domain::PlaybackStatus::Paused;
        state.title = Some("Трек из очереди".into());
        state.track = Some(noir_domain::Track {
            id: ids[0].clone(),
            title: "Трек из очереди".into(),
            available: true,
            ..Default::default()
        });
        state.queue_added = (1..ids.len()).collect();
        return Ok(());
    }
    let current = state.queue_index.ok_or("Очередь пуста.")?;
    if revision == 0 || state.queue_revision != revision || current >= state.queue.len() {
        return Err("Очередь изменилась. Проверьте список.");
    }
    let future = current + 1..state.queue.len();
    match edit {
        AddMany { ids } => {
            if ids.is_empty() || ids.len() > 1000 || state.queue.len() + ids.len() > 10000 {
                return Err("В очереди допускается до 10 000 треков; добавляйте до 1000 за раз.");
            }
            state
                .queue_added
                .extend(state.queue.len()..state.queue.len() + ids.len());
            state.queue.extend(ids);
        }
        Add { id, next } => {
            if state.queue.len() >= 10000 {
                return Err("В очереди уже 10 000 треков.");
            }
            let at = if next { current + 1 } else { state.queue.len() };
            state.queue.insert(at, id);
            for i in &mut state.queue_added {
                if *i >= at {
                    *i += 1;
                }
            }
            state.queue_added.push(at);
        }
        Remove { index } if future.contains(&index) => {
            state.queue.remove(index);
            state.queue_added.retain_mut(|i| {
                if *i == index {
                    return false;
                }
                if *i > index {
                    *i -= 1;
                }
                true
            });
        }
        Move { index, to } if future.contains(&index) && future.contains(&to) && index != to => {
            let moved = state.queue.remove(index);
            state.queue.insert(to, moved);
            for i in &mut state.queue_added {
                if *i == index {
                    *i = to;
                } else if *i > index && *i <= to {
                    *i -= 1;
                } else if *i >= to && *i < index {
                    *i += 1;
                }
            }
        }
        Clear => {
            state.queue.truncate(current + 1);
            state.queue_added.clear();
        }
        _ => return Err("Изменить можно только следующие треки."),
    }
    state.queue_revision = fastrand::u64(1..);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use noir_domain::MediaId;
    #[test]
    fn bulk_add_creates_paused_queue_and_preserves_order_atomically() {
        let ids = (1..=3)
            .map(|id| MediaId {
                provider: "yandex".into(),
                value: id.to_string(),
            })
            .collect::<Vec<_>>();
        let mut state = PlaybackState::default();
        edit(
            &mut state,
            0,
            noir_domain::QueueEdit::AddMany { ids: ids.clone() },
        )
        .unwrap();
        assert_eq!(state.status, noir_domain::PlaybackStatus::Paused);
        assert_eq!(state.queue, ids);
        let revision = state.queue_revision;
        edit(
            &mut state,
            revision,
            noir_domain::QueueEdit::AddMany { ids: ids.clone() },
        )
        .unwrap();
        assert_eq!(state.queue, [ids.clone(), ids].concat());
        let before = state.queue.clone();
        let revision = state.queue_revision;
        assert!(
            edit(
                &mut state,
                revision,
                noir_domain::QueueEdit::AddMany { ids: vec![] }
            )
            .is_err()
        );
        assert_eq!(state.queue, before);
        assert_eq!(state.queue_revision, revision);
    }

    #[test]
    fn edits_target_occurrences_and_reject_stale_indices() {
        use noir_domain::QueueEdit::*;
        let id = |i: u32| MediaId {
            provider: "yandex".into(),
            value: i.to_string(),
        };
        let mut s = PlaybackState {
            queue: vec![id(1), id(2), id(3)],
            queue_index: Some(0),
            queue_revision: 7,
            ..Default::default()
        };
        let change = |s: &mut PlaybackState, op| edit(s, s.queue_revision, op);
        change(
            &mut s,
            Add {
                id: id(3),
                next: true,
            },
        )
        .unwrap();
        assert!(edit(&mut s, 7, Clear).is_err());
        change(&mut s, Move { index: 1, to: 3 }).unwrap();
        change(&mut s, Remove { index: 2 }).unwrap();
        assert_eq!(s.queue_added, [2]);
        assert_eq!(s.queue, [id(1), id(2), id(3)]);
        assert!(change(&mut s, Remove { index: 0 }).is_err());
        assert!(
            change(
                &mut s,
                Move {
                    index: 1,
                    to: usize::MAX
                }
            )
            .is_err()
        );
        change(&mut s, Clear).unwrap();
        assert_eq!(s.queue, [id(1)]);
        s.wave_active = true;
        change(
            &mut s,
            Add {
                id: id(5),
                next: false,
            },
        )
        .unwrap();
        assert!(s.wave_active);
        assert_eq!(s.queue, [id(1), id(5)]);
    }
    #[test]
    fn repeat_and_shuffle_preserve_current_and_history() {
        let mut state = PlaybackState {
            queue: (1..=6)
                .map(|i| MediaId {
                    provider: "yandex".into(),
                    value: i.to_string(),
                })
                .collect(),
            queue_index: Some(1),
            ..Default::default()
        };
        let old = state.queue.clone();
        shuffle_upcoming(&mut state).unwrap();
        assert_eq!(old[..2], state.queue[..2]);
        let mut sorted = state.queue.clone();
        sorted.sort_by_key(|id| id.value.clone());
        assert_eq!(sorted, old);
        state.repeat = noir_domain::RepeatMode::One;
        assert_eq!(after_end(&state), Some(1));
        assert_eq!(adjacent(&state, true), Some(2));
        state.repeat = noir_domain::RepeatMode::All;
        state.queue_index = Some(5);
        assert_eq!(after_end(&state), Some(0));
        state.queue_index = Some(0);
        assert_eq!(adjacent(&state, false), Some(5));
        state.wave_active = true;
        assert_eq!(adjacent(&state, false), None);
        assert!(shuffle_upcoming(&mut state).is_err());
    }

    #[test]
    fn navigation_stops_at_boundaries_without_wrapping() {
        let mut state = PlaybackState {
            queue: ["1", "2", "3"]
                .map(|id| MediaId {
                    provider: "yandex".into(),
                    value: id.into(),
                })
                .to_vec(),
            queue_index: Some(1),
            ..Default::default()
        };
        assert_eq!(adjacent(&state, true), Some(2));
        assert_eq!(adjacent(&state, false), Some(0));
        state.queue_index = Some(2);
        assert_eq!(adjacent(&state, true), None);
        state.queue_index = Some(0);
        assert_eq!(adjacent(&state, false), None);
        state.queue.clear();
        assert_eq!(adjacent(&state, true), None);
    }
}
