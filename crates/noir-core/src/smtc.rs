//! Windows media controls. Only the audio owner opens audio or changes playback.
use crate::{artwork::Cache, audio::AudioOwner, queue};
use noir_domain::{MediaId, PlaybackState, PlaybackStatus, Request, SearchCategory};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::{RwLock, mpsc, watch};
use windows::{
    Foundation::TypedEventHandler,
    Media::{
        MediaPlaybackStatus as Status, MediaPlaybackType, Playback::MediaPlayer,
        SystemMediaTransportControls as Controls, SystemMediaTransportControlsButton as Button,
        SystemMediaTransportControlsButtonPressedEventArgs as Press,
    },
    Storage::{StorageFile, Streams::RandomAccessStreamReference},
    core::{HSTRING, Result},
};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct NowPlaying {
    generation: u64,
    playing: bool,
    next: bool,
    previous: bool,
    id: Option<MediaId>,
    title: String,
    artist: String,
}

pub(crate) fn publish(tx: &watch::Sender<Option<NowPlaying>>, state: &PlaybackState, opened: bool) {
    if !opened
        || !matches!(
            state.status,
            PlaybackStatus::Playing | PlaybackStatus::Paused | PlaybackStatus::Ended
        )
    {
        tx.send_if_modified(|item| item.take().is_some());
        return;
    }
    let playing = state.status == PlaybackStatus::Playing;
    let next = state.wave_active || queue::adjacent(state, true).is_some();
    let previous = queue::adjacent(state, false).is_some();
    tx.send_if_modified(|item| {
        if let Some(old) = item
            && old.generation == state.generation
        {
            if (old.playing, old.next, old.previous) == (playing, next, previous) {
                return false;
            }
            old.playing = playing;
            old.next = next;
            old.previous = previous;
        } else {
            // Local file names and paths stay out of lock screen metadata.
            let (id, title, artist) = match &state.track {
                Some(t) => (Some(t.id.clone()), t.title.clone(), t.artists.clone()),
                None => (None, "Локальный трек".into(), "Noir Flow".into()),
            };
            *item = Some(NowPlaying {
                generation: state.generation,
                playing,
                next,
                previous,
                id,
                title,
                artist,
            });
        }
        true
    });
}

fn command(button: Button, item: &NowPlaying) -> Option<Request> {
    match button {
        Button::Play if !item.playing => Some(Request::Resume),
        Button::Pause if item.playing => Some(Request::Pause),
        Button::Next if item.next => Some(Request::Next),
        Button::Previous if item.previous => Some(Request::Previous),
        _ => None,
    }
}

struct Panel {
    player: MediaPlayer,
    controls: Controls,
    subscription: i64,
}

impl Drop for Panel {
    fn drop(&mut self) {
        let _ = self.controls.RemoveButtonPressed(self.subscription);
        let _ = self.controls.SetIsEnabled(false);
        let _ = self.player.Close();
    }
}

impl Panel {
    fn open(
        current: watch::Receiver<Option<NowPlaying>>,
        commands: mpsc::Sender<(u64, Request)>,
    ) -> Result<Self> {
        // Source-less player supplies the Windows transport surface only.
        let player = MediaPlayer::new()?;
        player.CommandManager()?.SetIsEnabled(false)?;
        let controls = player.SystemMediaTransportControls()?;
        controls.SetIsEnabled(false)?;
        let subscription = controls.ButtonPressed(&TypedEventHandler::<Controls, Press>::new(
            move |_, args| {
                if let Some(args) = args.as_ref() {
                    let key = args.Button()?;
                    if let Some(item) = current.borrow().as_ref()
                        && let Some(request) = command(key, item)
                    {
                        let _ = commands.try_send((item.generation, request));
                    }
                }
                Ok(())
            },
        ))?;
        Ok(Self {
            player,
            controls,
            subscription,
        })
    }

    fn update(&self, item: &NowPlaying, cache: &mut Cache) -> Result<bool> {
        let c = &self.controls;
        let display = c.DisplayUpdater()?;
        display.ClearAll()?;
        display.SetType(MediaPlaybackType::Music)?;
        let music = display.MusicProperties()?;
        music.SetTitle(&HSTRING::from(item.title.as_str()))?;
        music.SetArtist(&HSTRING::from(item.artist.as_str()))?;
        cache.begin_category();
        let mut covered = false;
        if let Some(id) = &item.id
            && let Ok(Some(art)) = cache.get(id, SearchCategory::Tracks)
            && let Ok(file) = StorageFile::GetFileFromPathAsync(&HSTRING::from(art.path.as_str()))
                .and_then(|op| op.join())
            && let Ok(reference) = RandomAccessStreamReference::CreateFromFile(&file)
        {
            covered = display.SetThumbnail(&reference).is_ok();
        }
        display.Update()?;
        c.SetIsPlayEnabled(true)?;
        c.SetIsPauseEnabled(true)?;
        c.SetIsNextEnabled(item.next)?;
        c.SetIsPreviousEnabled(item.previous)?;
        c.SetPlaybackStatus(if item.playing {
            Status::Playing
        } else {
            Status::Paused
        })?;
        c.SetIsEnabled(true)?;
        Ok(covered || item.id.is_none())
    }
}

pub(crate) fn start(owner: &Arc<AudioOwner>, covers: PathBuf, boundary: Arc<RwLock<()>>) {
    let (commands, mut receiver) = mpsc::channel(4);
    let mut updates = owner.now_playing.clone();
    let owner = Arc::downgrade(owner);
    tokio::spawn(async move {
        while let Some((generation, request)) = receiver.recv().await {
            let Some(owner) = owner.upgrade() else { break };
            let Ok(_guard) = boundary.try_read() else {
                continue;
            };
            owner.submit(request, Some(generation)).await;
        }
    });
    let _ = std::thread::Builder::new()
        .name("noir-windows-media".into())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
            else {
                return;
            };
            runtime.block_on(async move {
                let mut panel = None;
                let mut cache = Cache::new(covers);
                let mut wait_cover = false;
                updates.mark_changed();
                loop {
                    let retry = if wait_cover {
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(3),
                            updates.changed(),
                        )
                        .await
                        {
                            Ok(Err(_)) => break,
                            Ok(Ok(())) => false,
                            Err(_) => true,
                        }
                    } else {
                        if updates.changed().await.is_err() {
                            break;
                        }
                        false
                    };
                    wait_cover = false;
                    let Some(item) = updates.borrow_and_update().clone() else {
                        panel = None;
                        continue;
                    };
                    if panel.is_none() {
                        let Ok(surface) = Panel::open(updates.clone(), commands.clone()) else {
                            tracing::warn!("windows_media_unavailable");
                            break;
                        };
                        panel = Some(surface);
                    }
                    if let Some(surface) = &panel {
                        match surface.update(&item, &mut cache) {
                            Ok(covered) => wait_cover = !covered && !retry,
                            Err(_) => {
                                tracing::warn!("windows_media_update_failed");
                                break;
                            }
                        }
                    }
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn media_controls_follow_real_player_without_leaking_paths_or_position_ticks() {
        let (tx, mut rx) = watch::channel(None);
        let mut state = PlaybackState {
            status: PlaybackStatus::Paused,
            title: Some("private.mp3".into()),
            generation: 7,
            ..Default::default()
        };
        publish(&tx, &state, false);
        assert!(rx.borrow().is_none());
        publish(&tx, &state, true);
        let item = rx.borrow_and_update().clone().unwrap();
        assert_eq!(item.title, "Локальный трек");
        assert!(matches!(
            command(Button::Play, &item),
            Some(Request::Resume)
        ));
        assert!(command(Button::Next, &item).is_none());
        state.position_ms = 1200;
        publish(&tx, &state, true);
        assert!(!rx.has_changed().unwrap());
        state.status = PlaybackStatus::Playing;
        state.wave_active = true;
        publish(&tx, &state, true);
        let item = rx.borrow_and_update().clone().unwrap();
        assert!(matches!(
            command(Button::Pause, &item),
            Some(Request::Pause)
        ));
        assert!(matches!(command(Button::Next, &item), Some(Request::Next)));
        assert!(command(Button::Previous, &item).is_none());
        state.status = PlaybackStatus::Error;
        publish(&tx, &state, true);
        assert!(rx.borrow().is_none());
    }
}
