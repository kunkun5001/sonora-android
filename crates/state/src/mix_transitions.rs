//! Per-pair mix transitions: how one playlist track joins the next, kept in
//! `state.sqlite` under the account and playlist they belong to. A pair is keyed
//! by its two track ids alone, so a pair that occurs twice in one playlist
//! shares one setting. Playback loads a playlist's pairs into memory when the
//! playlist starts and judges each join against them; the editor writes through
//! here and asks playback to load them again.

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use music::{Transition, TransitionCurve};
use rusqlite::{Connection, params};
use storage::Database;

use crate::{Session, Shelf};

/// The longest fade a pair or the always-on crossfade may take, in seconds.
pub const MAX_FADE_SECONDS: f64 = 12.0;
/// The most a pair may raise or lower either side, in decibels.
pub const MAX_GAIN_DB: f64 = 12.0;
/// How far a hand-edited database may move either track's edge before the
/// value stops being a span at all, in seconds. The editor itself holds an
/// edge only inside its own track, the way Spotify's editor does, so this
/// sits far past any track and exists so a stored infinity or a stray
/// enormous number cannot overflow a `Duration`.
const EDGE_SANITY_SECONDS: f64 = 7.0 * 24.0 * 60.0 * 60.0;

/// One pair's saved join, as the editor set it. The fade and the levels are
/// held inside their bounds when a plan is made, whatever a hand-edited
/// database says; either edge may stand anywhere in its track.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MixTransition {
    pub fade_seconds: f64,
    pub curve: TransitionCurve,
    pub start_offset: f64,
    pub end_trim: f64,
    pub from_gain_db: f64,
    pub to_gain_db: f64,
}

impl Default for MixTransition {
    /// A plain five-second equal-power fade, which is where an editor opens.
    fn default() -> Self {
        Self {
            fade_seconds: 5.0,
            curve: TransitionCurve::EqualPower,
            start_offset: 0.0,
            end_trim: 0.0,
            from_gain_db: 0.0,
            to_gain_db: 0.0,
        }
    }
}

impl MixTransition {
    /// The plan the engine mixes this pair by. Either edge may stand
    /// anywhere in its track, so nothing here holds them to a span of
    /// seconds; [`plan_within`](Self::plan_within) is where a plan meets
    /// the two tracks it joins.
    pub fn plan(&self) -> Transition {
        Transition {
            fade: seconds(self.fade_seconds.clamp(0.0, MAX_FADE_SECONDS)),
            curve: self.curve,
            start_offset: seconds(edge(self.start_offset)),
            end_trim: seconds(edge(self.end_trim)),
            from_gain_db: self.from_gain_db.clamp(-MAX_GAIN_DB, MAX_GAIN_DB) as f32,
            to_gain_db: self.to_gain_db.clamp(-MAX_GAIN_DB, MAX_GAIN_DB) as f32,
        }
    }

    /// [`plan`](Self::plan) held inside the two tracks it joins: the
    /// outgoing track cannot be trimmed past its own start, nor the
    /// incoming one started past its own end, whatever was saved against
    /// a longer pressing of either. A length of zero is a track whose
    /// length nobody reported, and its edge stands as saved.
    pub fn plan_within(&self, from: Duration, to: Duration) -> Transition {
        let mut plan = self.plan();
        if !from.is_zero() {
            plan.end_trim = plan.end_trim.min(from);
        }
        if !to.is_zero() {
            plan.start_offset = plan.start_offset.min(to);
        }
        plan
    }
}

/// A playlist's pairs, by the text form of the two track ids they join.
pub type MixPairs = HashMap<(String, String), MixTransition>;

/// A named fade the editor offers ready-made. A preset shapes the fade's
/// length and curve alone: where either track starts or stops, and how
/// loud each side stands, are the listener's own and a preset never moves
/// them back to a track's head or tail, the way Spotify's editor keeps
/// the edges where they were put. A pair whose fade and curve are exactly
/// a preset's shows the preset's name on its chip, wherever its edges
/// stand; anything else reads as custom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MixPreset {
    /// The Fluent key of the preset's name.
    pub key: &'static str,
    pub fade_seconds: f64,
    pub curve: TransitionCurve,
}

/// The presets the editor offers, gentlest first.
pub const MIX_PRESETS: [MixPreset; 4] = [
    MixPreset {
        key: "mix-preset-smooth",
        fade_seconds: 5.0,
        curve: TransitionCurve::EqualPower,
    },
    MixPreset {
        key: "mix-preset-long",
        fade_seconds: 10.0,
        curve: TransitionCurve::EqualPower,
    },
    MixPreset {
        key: "mix-preset-quick",
        fade_seconds: 2.0,
        curve: TransitionCurve::Linear,
    },
    MixPreset {
        key: "mix-preset-cut",
        fade_seconds: 0.5,
        curve: TransitionCurve::Steep,
    },
];

impl MixTransition {
    /// Takes a preset's fade and curve, leaving both edges and both
    /// levels exactly where they stand.
    pub fn apply_preset(&mut self, preset: MixPreset) {
        self.fade_seconds = preset.fade_seconds;
        self.curve = preset.curve;
    }

    /// The preset whose fade and curve these values are exactly, if one
    /// matches. The edges and levels do not count: a pair shaped to start
    /// a minute in is still the preset it fades by.
    pub fn preset(&self) -> Option<MixPreset> {
        MIX_PRESETS
            .into_iter()
            .find(|preset| preset.fade_seconds == self.fade_seconds && preset.curve == self.curve)
    }
}

/// The scope and provider a playlist's pairs are kept under. A local playlist
/// belongs to the music folder whoever is signed in; a streaming one belongs to
/// the signed-in account, so another account on the same provider keeps its own
/// pairs for a playlist id both can see. A guest or an offline run has no
/// account id and shares the guest scope.
pub fn scope(session: &Session, shelf: Shelf) -> Option<(String, &'static str)> {
    match shelf {
        Shelf::Local => {
            let provider = session.local_slug();
            Some((format!("{provider}:local"), provider))
        }
        Shelf::Streaming => {
            let provider = session.streaming_slug()?;
            let account = session.own_id().unwrap_or("guest");
            Some((format!("{provider}:{account}"), provider))
        }
    }
}

/// The playlist id pairs are stored under. YouTube hands a playlist out both
/// bare and with a `VL` browse prefix; the bare form is the one kept, whichever
/// form the caller arrived with.
fn stored_playlist(provider: &str, playlist_id: &str) -> String {
    match provider {
        "youtube" => playlist_id
            .strip_prefix("VL")
            .unwrap_or(playlist_id)
            .to_owned(),
        _ => playlist_id.to_owned(),
    }
}

/// The `mix_transitions` table in `state.sqlite`.
#[derive(Clone)]
pub struct MixTransitions {
    database: Database,
}

impl MixTransitions {
    pub fn new(database: Database) -> Self {
        Self { database }
    }

    fn open(&self) -> Result<Connection> {
        self.database.open().context("cannot open mix transitions")
    }

    /// Every pair saved for one playlist, for playback to hold while it plays.
    pub fn load(&self, scope: &str, provider: &str, playlist_id: &str) -> Result<MixPairs> {
        let playlist_id = stored_playlist(provider, playlist_id);
        let connection = self.open()?;
        let mut statement = connection.prepare(
            "SELECT from_track, to_track, fade_seconds, curve, start_offset, end_trim, \
                    from_gain_db, to_gain_db \
             FROM mix_transitions \
             WHERE scope = ?1 AND provider = ?2 AND playlist_id = ?3",
        )?;
        let rows = statement.query_map(params![scope, provider, playlist_id], |row| {
            Ok((
                (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
                MixTransition {
                    fade_seconds: row.get(2)?,
                    curve: TransitionCurve::from_index(row.get(3)?),
                    start_offset: row.get(4)?,
                    end_trim: row.get(5)?,
                    from_gain_db: row.get(6)?,
                    to_gain_db: row.get(7)?,
                },
            ))
        })?;
        let mut pairs = MixPairs::new();
        for row in rows {
            let (pair, transition) = row?;
            pairs.insert(pair, transition);
        }
        Ok(pairs)
    }

    /// Saves one pair's join, replacing whatever the pair had.
    #[allow(clippy::too_many_arguments)]
    pub fn save(
        &self,
        scope: &str,
        provider: &str,
        playlist_id: &str,
        from_track: &str,
        to_track: &str,
        transition: &MixTransition,
    ) -> Result<()> {
        let playlist_id = stored_playlist(provider, playlist_id);
        let updated_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() as i64);
        self.open()?.execute(
            "INSERT INTO mix_transitions \
                (scope, provider, playlist_id, from_track, to_track, fade_seconds, curve, \
                 start_offset, end_trim, from_gain_db, to_gain_db, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
             ON CONFLICT (scope, provider, playlist_id, from_track, to_track) DO UPDATE SET \
                fade_seconds = excluded.fade_seconds, curve = excluded.curve, \
                start_offset = excluded.start_offset, end_trim = excluded.end_trim, \
                from_gain_db = excluded.from_gain_db, to_gain_db = excluded.to_gain_db, \
                updated_at = excluded.updated_at",
            params![
                scope,
                provider,
                playlist_id,
                from_track,
                to_track,
                transition.fade_seconds,
                transition.curve.index(),
                transition.start_offset,
                transition.end_trim,
                transition.from_gain_db,
                transition.to_gain_db,
                updated_at,
            ],
        )?;
        Ok(())
    }

    /// Forgets one pair's join, so the pair joins as the settings say again.
    pub fn delete(
        &self,
        scope: &str,
        provider: &str,
        playlist_id: &str,
        from_track: &str,
        to_track: &str,
    ) -> Result<()> {
        let playlist_id = stored_playlist(provider, playlist_id);
        self.open()?.execute(
            "DELETE FROM mix_transitions \
             WHERE scope = ?1 AND provider = ?2 AND playlist_id = ?3 \
               AND from_track = ?4 AND to_track = ?5",
            params![scope, provider, playlist_id, from_track, to_track],
        )?;
        Ok(())
    }

    /// Whether the playlist page shows its mix chips, as the listener left
    /// the playlist's Mix toggle. A playlist never toggled shows none.
    pub fn enabled(&self, scope: &str, provider: &str, playlist_id: &str) -> Result<bool> {
        let playlist_id = stored_playlist(provider, playlist_id);
        let enabled = self.open()?.query_row(
            "SELECT enabled FROM mix_playlists \
             WHERE scope = ?1 AND provider = ?2 AND playlist_id = ?3",
            params![scope, provider, playlist_id],
            |row| row.get::<_, i64>(0),
        );
        match enabled {
            Ok(enabled) => Ok(enabled != 0),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Remembers where the playlist's Mix toggle stands.
    pub fn set_enabled(
        &self,
        scope: &str,
        provider: &str,
        playlist_id: &str,
        enabled: bool,
    ) -> Result<()> {
        let playlist_id = stored_playlist(provider, playlist_id);
        self.open()?.execute(
            "INSERT INTO mix_playlists (scope, provider, playlist_id, enabled) \
             VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT (scope, provider, playlist_id) DO UPDATE SET \
                enabled = excluded.enabled",
            params![scope, provider, playlist_id, i64::from(enabled)],
        )?;
        Ok(())
    }
}

/// A span of `seconds`, which the caller has already held inside its bounds.
fn seconds(seconds: f64) -> Duration {
    Duration::from_secs_f64(seconds.max(0.0))
}

/// One edge's saved seconds, held to a span a `Duration` can carry. A value
/// that is not a number at all reads as no move, rather than as a panic.
fn edge(seconds: f64) -> f64 {
    match seconds.is_finite() {
        true => seconds.clamp(0.0, EDGE_SANITY_SECONDS),
        false => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, MixTransitions) {
        let root = tempfile::tempdir().unwrap();
        let store = MixTransitions::new(Database::at(root.path().join("state.sqlite")));
        (root, store)
    }

    #[test]
    fn a_saved_pair_loads_back_and_deletes() {
        let (_root, store) = store();
        let transition = MixTransition {
            fade_seconds: 8.0,
            curve: TransitionCurve::Steep,
            start_offset: 2.5,
            end_trim: 4.0,
            from_gain_db: -3.0,
            to_gain_db: 1.5,
        };
        store
            .save("spotify:me", "spotify", "pl1", "a", "b", &transition)
            .unwrap();
        // another account's pair for the same playlist is a different setting
        store
            .save(
                "spotify:other",
                "spotify",
                "pl1",
                "a",
                "b",
                &MixTransition::default(),
            )
            .unwrap();
        let pairs = store.load("spotify:me", "spotify", "pl1").unwrap();
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[&("a".to_owned(), "b".to_owned())], transition);

        store
            .delete("spotify:me", "spotify", "pl1", "a", "b")
            .unwrap();
        assert!(
            store
                .load("spotify:me", "spotify", "pl1")
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store.load("spotify:other", "spotify", "pl1").unwrap().len(),
            1
        );
    }

    #[test]
    fn a_youtube_playlist_is_kept_under_its_bare_id() {
        let (_root, store) = store();
        store
            .save(
                "youtube:me",
                "youtube",
                "VLPL123",
                "a",
                "b",
                &MixTransition::default(),
            )
            .unwrap();
        assert_eq!(
            store.load("youtube:me", "youtube", "PL123").unwrap().len(),
            1
        );
        assert_eq!(
            store
                .load("youtube:me", "youtube", "VLPL123")
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_playlists_mix_toggle_is_remembered_per_account() {
        let (_root, store) = store();
        assert!(!store.enabled("youtube:me", "youtube", "VLPL1").unwrap());
        store
            .set_enabled("youtube:me", "youtube", "VLPL1", true)
            .unwrap();
        assert!(store.enabled("youtube:me", "youtube", "PL1").unwrap());
        assert!(!store.enabled("youtube:other", "youtube", "PL1").unwrap());
        store
            .set_enabled("youtube:me", "youtube", "PL1", false)
            .unwrap();
        assert!(!store.enabled("youtube:me", "youtube", "PL1").unwrap());
    }

    #[test]
    fn only_an_exact_preset_reads_as_one() {
        assert_eq!(
            MixTransition::default().preset().map(|preset| preset.key),
            Some("mix-preset-smooth")
        );
        let tweaked = MixTransition {
            fade_seconds: 5.5,
            ..MixTransition::default()
        };
        assert_eq!(tweaked.preset(), None);
    }

    #[test]
    fn a_preset_moves_the_fade_alone_and_never_the_edges() {
        // edges put a minute into each track stay put when a preset is
        // picked, and the pair still reads as that preset
        let mut transition = MixTransition {
            start_offset: 65.0,
            end_trim: 80.0,
            from_gain_db: -3.0,
            to_gain_db: 1.5,
            ..MixTransition::default()
        };
        transition.apply_preset(MIX_PRESETS[3]);
        assert_eq!(transition.fade_seconds, 0.5);
        assert_eq!(transition.curve, TransitionCurve::Steep);
        assert_eq!(transition.start_offset, 65.0);
        assert_eq!(transition.end_trim, 80.0);
        assert_eq!(transition.from_gain_db, -3.0);
        assert_eq!(transition.to_gain_db, 1.5);
        assert_eq!(
            transition.preset().map(|preset| preset.key),
            Some("mix-preset-cut")
        );
    }

    #[test]
    fn a_plan_holds_its_values_inside_their_bounds() {
        let plan = MixTransition {
            fade_seconds: 60.0,
            curve: TransitionCurve::Linear,
            start_offset: -1.0,
            end_trim: 90.0,
            from_gain_db: -40.0,
            to_gain_db: 40.0,
        }
        .plan();
        assert_eq!(plan.fade, Duration::from_secs(12));
        assert_eq!(plan.start_offset, Duration::ZERO);
        // an edge stands wherever in its track it was put, past thirty
        // seconds as readily as inside them
        assert_eq!(plan.end_trim, Duration::from_secs(90));
        assert_eq!(plan.from_gain_db, -12.0);
        assert_eq!(plan.to_gain_db, 12.0);
    }

    #[test]
    fn a_plan_stands_inside_the_tracks_it_joins() {
        let transition = MixTransition {
            start_offset: 240.0,
            end_trim: 240.0,
            ..MixTransition::default()
        };
        let plan = transition.plan_within(Duration::from_secs(180), Duration::from_secs(200));
        assert_eq!(plan.end_trim, Duration::from_secs(180));
        assert_eq!(plan.start_offset, Duration::from_secs(200));
        // a track whose length nobody reported keeps its edge as saved
        let plan = transition.plan_within(Duration::ZERO, Duration::ZERO);
        assert_eq!(plan.end_trim, Duration::from_secs(240));
        assert_eq!(plan.start_offset, Duration::from_secs(240));
    }
}
