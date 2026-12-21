use crate::AppWindow;
use noir_domain::{MediaId, Request, SearchCategory};
use slint::{ComponentHandle, Image, Model};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
    sync::{Arc, Condvar, Mutex},
};

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    category: SearchCategory,
    id: MediaId,
}
impl Key {
    fn request(&self) -> Request {
        if self.category == SearchCategory::Tracks {
            Request::Artwork {
                id: self.id.clone(),
            }
        } else {
            Request::ArtworkEntity {
                category: self.category,
                id: self.id.clone(),
            }
        }
    }
}
#[derive(Default)]
struct Pending {
    generation: u64,
    begin: bool,
    ready: bool,
    halted: bool,
    bulk: VecDeque<Key>,
    priority: VecDeque<Key>,
    queued: HashSet<Key>,
    paths: HashMap<Key, Option<String>>,
    category: HashSet<Key>,
}
#[derive(Default)]
struct Shared {
    state: Mutex<Pending>,
    ready: Condvar,
}

fn next_artwork(state: &mut Pending) -> Option<Key> {
    loop {
        let (id, bulk) = if let Some(id) = state.priority.pop_front() {
            (id, false)
        } else {
            (state.bulk.pop_front()?, true)
        };
        // Bulk reads also protect this category in Core's disk cache, including already known paths.
        if !bulk && state.paths.contains_key(&id) {
            state.queued.remove(&id);
            continue;
        }
        return Some(id);
    }
}
#[derive(Clone)]
struct Controller {
    shared: Arc<Shared>,
    images: Rc<RefCell<VecDeque<(Key, Image)>>>,
}
impl Controller {
    fn image(&self, id: Key) -> Image {
        if id.id.provider != "yandex"
            || id.id.value.is_empty()
            || id.category == SearchCategory::All
        {
            return Image::default();
        }
        let cached_index = { self.images.borrow().iter().position(|(key, _)| key == &id) };
        if let Some(index) = cached_index {
            let mut images = self.images.borrow_mut();
            let item = images.remove(index).unwrap();
            let image = item.1.clone();
            images.push_back(item);
            return image;
        }
        let mut state = self.shared.state.lock().unwrap();
        match state.paths.get(&id).cloned() {
            Some(Some(path)) => {
                drop(state);
                let Ok(image) = Image::load_from_path(std::path::Path::new(&path)) else {
                    let mut state = self.shared.state.lock().unwrap();
                    // Only an evicted file needs fetching again; a corrupt file must not create a request loop.
                    if std::path::Path::new(&path).exists() {
                        state.paths.insert(id, None);
                        return Image::default();
                    }
                    state.paths.remove(&id);
                    if !state.halted && state.priority.len() < 32 && state.queued.insert(id.clone())
                    {
                        state.priority.push_back(id);
                        self.shared.ready.notify_one();
                    }
                    return Image::default();
                };
                let mut images = self.images.borrow_mut();
                if images.len() == 128 {
                    images.pop_front();
                }
                images.push_back((id, image.clone()));
                image
            }
            Some(None) => Image::default(),
            None => {
                if !state.halted && state.priority.len() < 32 && state.queued.insert(id.clone()) {
                    state.priority.push_back(id);
                    self.shared.ready.notify_one();
                }
                Image::default()
            }
        }
    }
}

pub(crate) fn attach(ui: &AppWindow) {
    let controller = Controller {
        shared: Arc::new(Shared::default()),
        images: Rc::new(RefCell::new(VecDeque::new())),
    };
    let image = controller.clone();
    ui.on_artwork_needed(move |provider, id| {
        image.image(Key {
            category: SearchCategory::Tracks,
            id: MediaId {
                provider: provider.into(),
                value: id.into(),
            },
        })
    });
    let image = controller.clone();
    ui.on_catalog_artwork_needed(move |kind, provider, id| {
        if !(1..=4).contains(&kind) {
            return Image::default();
        }
        image.image(Key {
            category: crate::catalog::category_from_index(kind),
            id: MediaId {
                provider: provider.into(),
                value: id.into(),
            },
        })
    });
    let shared = controller.shared.clone();
    let weak = ui.as_weak();
    ui.on_reset_artwork(move || {
        let mut state = shared.state.lock().unwrap();
        state.generation += 1;
        state.bulk.clear();
        state.priority.clear();
        state.queued.clear();
        state.paths.clear();
        state.category.clear();
        state.halted = false;
        state.begin = false;
        if let Some(ui) = weak.upgrade() {
            state.ready = matches!(ui.get_view(), 1 | 2 | 6 | 7 | 8 | 9 | 10 | 11);
            state.begin = state.ready;
        }
        shared.ready.notify_one();
    });
    let shared = controller.shared.clone();
    let weak = ui.as_weak();
    ui.on_load_category_artwork(move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let mut state = shared.state.lock().unwrap();
        state.generation += 1;
        state.bulk.clear();
        state.priority.clear();
        state.queued.clear();
        if state.paths.len() > 4096 {
            state.paths.clear();
        }
        state.category.clear();
        state.halted = false;
        state.begin = true;
        state.ready = true;
        for track in ui.get_tracks().iter() {
            if track.provider.as_str() != "yandex" {
                continue;
            }
            let id = Key {
                category: SearchCategory::Tracks,
                id: MediaId {
                    provider: track.provider.into(),
                    value: track.id.into(),
                },
            };
            if state.category.insert(id.clone()) {
                state.bulk.push_back(id);
            }
        }
        if ui.get_catalog_artwork_supported() {
            for item in ui
                .get_catalog_items()
                .iter()
                .filter(|item| matches!(item.kind, 2..=4) && item.provider.as_str() == "yandex")
            {
                let id = Key {
                    category: crate::catalog::category_from_index(item.kind),
                    id: MediaId {
                        provider: item.provider.into(),
                        value: item.id.into(),
                    },
                };
                if state.category.insert(id.clone()) {
                    state.bulk.push_back(id);
                }
            }
        }
        let current = Key {
            category: SearchCategory::Tracks,
            id: MediaId {
                provider: ui.get_current_provider().into(),
                value: ui.get_current_id().into(),
            },
        };
        if current.id.provider == "yandex" && !current.id.value.is_empty() {
            state.queued.insert(current.clone());
            state.priority.push_back(current);
        }

        drop(state);

        ui.set_artwork_revision(ui.get_artwork_revision().wrapping_add(1));
        shared.ready.notify_one();
    });
    let shared = controller.shared;
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        loop {
            let (generation, request, id) = {
                let mut state = shared.state.lock().unwrap();
                loop {
                    if state.ready && !state.halted {
                        if state.begin {
                            state.begin = false;
                            break (state.generation, Request::ArtworkCategory, None);
                        }
                        if let Some(id) = next_artwork(&mut state) {
                            break (state.generation, id.request(), Some(id));
                        }
                    }
                    state = shared
                        .ready
                        .wait_timeout(state, std::time::Duration::from_secs(2))
                        .unwrap()
                        .0;
                }
            };
            let result = noir_ipc::request(&request);
            let mut state = shared.state.lock().unwrap();
            if state.generation != generation {
                continue;
            }
            let failed = result
                .as_ref()
                .map_or(true, |snapshot| snapshot.failed != Some(false));
            if failed {
                state.halted = true;
                state.bulk.clear();
                state.priority.clear();
                let _ = weak.upgrade_in_event_loop(|ui| {
                    ui.invoke_show_error(
                        "Загрузка обложек остановлена. Обновите категорию после устранения ошибки."
                            .into(),
                    )
                });
                continue;
            }
            if let Some(id) = id {
                state.queued.remove(&id);
                let path = result.unwrap().artwork.map(|art| art.path);
                state.paths.insert(id, path);
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_artwork_revision(ui.get_artwork_revision().wrapping_add(1));
                });
            }
        }
    });
}

#[test]
fn cached_category_still_registers_with_core_and_visible_requests_take_priority() {
    let cached = Key {
        category: SearchCategory::Tracks,
        id: MediaId {
            provider: "yandex".into(),
            value: "1".into(),
        },
    };
    let visible = Key {
        id: MediaId {
            value: "2".into(),
            ..cached.id.clone()
        },
        ..cached.clone()
    };
    let mut pending = Pending::default();
    pending
        .paths
        .insert(cached.clone(), Some("cached.png".into()));
    pending.priority.push_back(cached.clone());
    pending.priority.push_back(visible.clone());
    pending.bulk.push_back(cached.clone());
    assert!(next_artwork(&mut pending) == Some(visible));
    assert!(next_artwork(&mut pending) == Some(cached));
    assert!(next_artwork(&mut pending).is_none());
}
