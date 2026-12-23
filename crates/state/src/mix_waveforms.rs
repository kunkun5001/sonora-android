//! The waveforms the mix editor draws its pair by, read once per track and
//! kept while the page stands.
//!
//! A waveform comes from wherever one can be had: a provider that draws its
//! own (SoundCloud), a local file decoded where it lies, a kept copy in the
//! vault (a download, or the cached copy of a track that played, which the
//! editor's own preview leaves behind), or a provider whose stream is plain
//! enough to fetch for the drawing (YouTube Music). The other streaming
//! providers keep their audio protected in ways nobody here opens for a
//! drawing (Spotify's granted key, Deezer's striping, Apple's Widevine,
//! Tidal's), and the plain-download servers keep theirs under a server
//! identity only their engine knows, so a pair of theirs that was never
//! kept draws the envelope alone, as every pair did before.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, Entity, Task};
use music::features::{KeptWaveforms, StreamedWaveforms, Waveforms};
use music::vault::Vault;
use music::{Track, TrackId};

use crate::{Io, Session, Shelf};

/// How often a kept waveform that was not there yet is asked for again, and
/// how many times: the editor's preview is playing the pair meanwhile, and
/// what it plays is kept in the vault's cache as it arrives, so a Spotify
/// pair that was never downloaded fills in once its preview has fetched it.
const RETRY_EVERY: Duration = Duration::from_secs(4);
const RETRIES: u32 = 8;

/// Waveforms for the tracks the mix editor has opened, by track id. A track
/// read and found to have none is kept as such, so opening its pair again
/// asks nobody twice, unless a kept copy could have arrived since.
pub struct MixWaveforms {
    session: Entity<Session>,
    io: Io,
    levels: HashMap<TrackId, Option<Rc<Vec<f32>>>>,
    loading: HashSet<TrackId>,
    tasks: HashMap<TrackId, Task<()>>,
    /// Tracks being asked for again while their preview fetches them, with
    /// what asking again needs and how many asks are left.
    waiting: HashMap<TrackId, (Track, Option<String>, Arc<Vault>, u32)>,
    retries: HashMap<TrackId, Task<()>>,
}

impl MixWaveforms {
    pub fn new(session: Entity<Session>, io: Io) -> Self {
        Self {
            session,
            io,
            levels: HashMap::new(),
            loading: HashSet::new(),
            tasks: HashMap::new(),
            waiting: HashMap::new(),
            retries: HashMap::new(),
        }
    }

    /// The waveform of `id` as read so far, or `None` while it is still
    /// being read or where none could be had.
    pub fn get(&self, id: &TrackId) -> Option<Rc<Vec<f32>>> {
        self.levels.get(id).cloned().flatten()
    }

    /// Whether `id`'s waveform is still being read, or being waited for
    /// while the pair's preview fetches the track into the cache.
    pub fn loading(&self, id: &TrackId) -> bool {
        self.loading.contains(id) || self.waiting.contains_key(id)
    }

    /// Reads the waveforms of `tracks` that are not held yet. `provider` is
    /// the slug of the provider the pair belongs to, and `vault` is where
    /// kept tracks are.
    pub fn load(
        &mut self,
        tracks: &[Track],
        provider: Option<&str>,
        vault: Arc<Vault>,
        cx: &mut Context<Self>,
    ) {
        for track in tracks {
            // Opening a pair asks afresh, however an earlier opening's
            // waiting ended.
            if let Some(id) = &track.id {
                self.waiting.remove(id);
                self.retries.remove(id);
            }
            self.load_one(
                track.clone(),
                provider.map(str::to_owned),
                vault.clone(),
                cx,
            );
        }
    }

    fn load_one(
        &mut self,
        track: Track,
        provider: Option<String>,
        vault: Arc<Vault>,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = track.id.clone() else {
            return;
        };
        if self.loading.contains(&id) {
            return;
        }
        let features = self
            .session
            .read(cx)
            .features_of(Shelf::of_track(&id))
            .clone();
        let drawn = features.get::<dyn Waveforms>();
        let kept = features.get::<dyn KeptWaveforms>();
        let streamed = features.get::<dyn StreamedWaveforms>();
        // A waveform already read stands. One found missing stands too,
        // unless it could have arrived since as a kept copy, which is cheap
        // to ask about again where the provider reads its kept copies.
        match self.levels.get(&id) {
            Some(Some(_)) => return,
            Some(None) if kept.is_none() => return,
            _ => {}
        }
        let listed = match &id {
            TrackId::Provider(listed) => Some(listed.clone()),
            // A local file's id in its text form names its path, which
            // is what the local waveform reader asks for.
            TrackId::Local(_) => Some(id.to_string()),
            TrackId::Station(_) => None,
        };
        if drawn.is_none() && kept.is_none() && streamed.is_none() {
            self.levels.insert(id, None);
            return;
        }
        // Only a kept copy is waited for: a streamed fetch that failed is
        // not repeated behind the listener's back, and opening the pair
        // again asks once more.
        let waited = kept.is_some() && streamed.is_none();
        self.loading.insert(id.clone());
        let fetched = vault.clone();
        let task = self.io.load(
            async move {
                if let (Some(drawn), Some(listed)) = (&drawn, &listed) {
                    match drawn.waveform(listed).await {
                        Ok(levels) => return Ok(levels),
                        Err(error) => {
                            log::warn!("mix: cannot read a waveform: {error:#}");
                        }
                    }
                }
                if let (Some(kept), Some(listed)) = (&kept, &listed) {
                    match kept.kept_waveform(listed, fetched.clone()).await {
                        Ok(Some(levels)) => return Ok(Some(levels)),
                        Ok(None) => {}
                        Err(error) => {
                            log::warn!("mix: cannot read a waveform: {error:#}");
                        }
                    }
                }
                if let (Some(streamed), Some(listed)) = (&streamed, &listed) {
                    match streamed.streamed_waveform(listed, fetched.clone()).await {
                        Ok(levels) => return Ok(levels),
                        Err(error) => {
                            log::warn!("mix: cannot read a waveform: {error:#}");
                        }
                    }
                }
                Ok(None)
            },
            {
                let id = id.clone();
                move |this: &mut Self, loaded, cx| {
                    this.loading.remove(&id);
                    this.tasks.remove(&id);
                    let levels = match loaded {
                        Ok(levels) => levels.filter(|levels| !levels.is_empty()),
                        Err(error) => {
                            log::warn!("mix: cannot read a waveform: {error:#}");
                            None
                        }
                    };
                    if levels.is_some() {
                        this.waiting.remove(&id);
                        this.retries.remove(&id);
                    } else if waited {
                        this.wait(id.clone(), track, provider, vault, cx);
                    }
                    this.levels.insert(id, levels.map(Rc::new));
                    cx.notify();
                }
            },
            cx,
        );
        self.tasks.insert(id, task);
    }

    /// Asks again for a kept waveform that was not there yet, a few times
    /// over, while the pair's preview fetches the track into the cache.
    fn wait(
        &mut self,
        id: TrackId,
        track: Track,
        provider: Option<String>,
        vault: Arc<Vault>,
        cx: &mut Context<Self>,
    ) {
        let left = match self.waiting.get(&id) {
            Some((_, _, _, left)) => *left,
            None => RETRIES,
        };
        if left == 0 {
            self.waiting.remove(&id);
            self.retries.remove(&id);
            return;
        }
        self.waiting
            .insert(id.clone(), (track, provider, vault, left - 1));
        let waited_id = id.clone();
        let retry = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RETRY_EVERY).await;
            this.update(cx, |this, cx| {
                this.retries.remove(&waited_id);
                if let Some((track, provider, vault, _)) = this.waiting.get(&waited_id).cloned() {
                    this.load_one(track, provider, vault, cx);
                }
            })
            .ok();
        });
        self.retries.insert(id, retry);
    }
}
