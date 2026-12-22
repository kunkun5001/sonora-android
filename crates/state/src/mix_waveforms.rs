//! The waveforms the mix editor draws its pair by, read once per track and
//! kept while the page stands.
//!
//! A waveform comes from wherever one can be had without fetching audio for
//! the drawing: a provider that draws its own (SoundCloud), a local file
//! decoded where it lies, a downloaded YouTube track, whose kept bytes
//! are the plain audio YouTube sent, or a provider that reads one out of
//! its kept copy itself (Spotify decrypts a download with the key sealed
//! beside it). The other streaming providers keep their downloads
//! protected in ways nobody here opens (Deezer's striping, Apple's
//! Widevine, Tidal's), and the plain-download servers keep theirs under a
//! server identity only their engine knows, so those pairs, and a Spotify
//! pair not downloaded, draw the envelope alone, as every pair did before.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{Context, Entity, Task};
use music::features::{KeptWaveforms, Waveforms};
use music::vault::Vault;
use music::{Track, TrackId};

use crate::{Io, Session, Shelf};

/// How many levels a waveform is read at, however wide it is drawn: enough
/// that a beat stands in the few seconds a lane shows.
const BUCKETS: usize = 1800;

/// Waveforms for the tracks the mix editor has opened, by track id. A track
/// read and found to have none is kept as such, so opening its pair again
/// asks nobody twice.
pub struct MixWaveforms {
    session: Entity<Session>,
    io: Io,
    levels: HashMap<TrackId, Option<Rc<Vec<f32>>>>,
    loading: HashSet<TrackId>,
    tasks: HashMap<TrackId, Task<()>>,
}

impl MixWaveforms {
    pub fn new(session: Entity<Session>, io: Io) -> Self {
        Self {
            session,
            io,
            levels: HashMap::new(),
            loading: HashSet::new(),
            tasks: HashMap::new(),
        }
    }

    /// The waveform of `id` as read so far, or `None` while it is still
    /// being read or where none could be had.
    pub fn get(&self, id: &TrackId) -> Option<Rc<Vec<f32>>> {
        self.levels.get(id).cloned().flatten()
    }

    /// Whether `id`'s waveform is still being read.
    pub fn loading(&self, id: &TrackId) -> bool {
        self.loading.contains(id)
    }

    /// Reads the waveforms of `tracks` that are not held yet. `provider` is
    /// the slug of the provider the pair belongs to, which is what tells a
    /// downloaded track whose kept bytes decode from one whose do not, and
    /// `vault` is where downloads are kept.
    pub fn load(
        &mut self,
        tracks: &[Track],
        provider: Option<&str>,
        vault: Arc<Vault>,
        cx: &mut Context<Self>,
    ) {
        for track in tracks {
            let Some(id) = track.id.clone() else {
                continue;
            };
            if self.loading.contains(&id) {
                continue;
            }
            let features = self
                .session
                .read(cx)
                .features_of(Shelf::of_track(&id))
                .clone();
            let drawn = features.get::<dyn Waveforms>();
            let kept = features.get::<dyn KeptWaveforms>();
            // A waveform already read stands. One found missing stands too,
            // unless it could have arrived since as a download, which is
            // cheap to ask about again where the provider reads its kept
            // copies.
            match self.levels.get(&id) {
                Some(Some(_)) => continue,
                Some(None) if kept.is_none() => continue,
                _ => {}
            }
            let listed = match &id {
                TrackId::Provider(listed) => Some(listed.clone()),
                // A local file's id in its text form names its path, which
                // is what the local waveform reader asks for.
                TrackId::Local(_) => Some(id.to_string()),
                TrackId::Station(_) => None,
            };
            let downloaded = match (provider, &id) {
                (Some("youtube"), TrackId::Provider(listed)) => Some(listed.clone()),
                _ => None,
            };
            if drawn.is_none() && kept.is_none() && downloaded.is_none() {
                self.levels.insert(id, None);
                continue;
            }
            self.loading.insert(id.clone());
            let vault = vault.clone();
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
                        match kept.kept_waveform(listed, vault.clone()).await {
                            Ok(levels) => return Ok(levels),
                            Err(error) => {
                                log::warn!("mix: cannot read a waveform: {error:#}");
                            }
                        }
                    }
                    let Some(listed) = downloaded else {
                        return Ok(None);
                    };
                    tokio::task::spawn_blocking(move || {
                        let Some((_, reader)) = vault.shelf("youtube").open_pinned(&listed) else {
                            return Ok(None);
                        };
                        music::waveform::levels(reader, BUCKETS)
                    })
                    .await
                    .map_err(anyhow::Error::from)?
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
                        this.levels.insert(id, levels.map(Rc::new));
                        cx.notify();
                    }
                },
                cx,
            );
            self.tasks.insert(id, task);
        }
    }
}
