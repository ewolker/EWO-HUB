//! An ordinary queue remains editable while its continuation is being prepared.
use super::*;

pub(super) const AUTO: &str = "ewo:auto";

impl MediaState {
    pub(super) fn auto_enabled(&self) -> bool {
        self.auto_mix
            && self.station.is_none()
            && self.repeat != "all"
            && self.repeat != "one"
            && matches!(
                self.owner.as_str(),
                "yandex.music" | "ewo.collection" | "local.music"
            )
    }

    pub(super) fn ready_for_mix(&self) -> bool {
        self.auto_enabled()
            && self.mix_start.is_none()
            && self.playing
            && !self.preview
            && self.track.is_some()
            && (self.navigation.pending.is_some()
                || if self.shuffle {
                    self.navigation.history.len() + 1 >= self.queue.len()
                } else {
                    self.index + 1 == self.queue.len()
                })
    }

    pub(super) fn drop_continuation(&mut self) {
        if let Some(start) = self.mix_start.take() {
            if self.station.as_deref() == Some(MIX_STATION) {
                self.station = None;
                self.wave_seed = None;
            }
            self.queue.truncate(start.max(self.index + 1));
            self.navigation.reset();
        }
    }

    pub(super) fn insert_manual(&mut self, track: MediaTrack) {
        if let Some(start) = self.mix_start {
            let at = start.max(self.index + 1).min(self.queue.len());
            self.queue.insert(at, track);
            self.mix_start = Some(at + 1);
            self.navigation.cancel();
        } else {
            self.queue.push(track);
        }
    }
}

impl MediaService {
    pub fn set_auto_mix(self: &Arc<Self>, enabled: bool) -> MediaState {
        let mut state = self.lock();
        if state.auto_mix == enabled {
            return state.clone();
        }
        state.auto_mix = enabled;
        if !enabled {
            state.drop_continuation();
            state.navigation.cancel();
        }
        state.revision = self.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let snapshot = state.clone();
        drop(state);
        self.publish(snapshot.clone());
        if snapshot.ready_for_mix() {
            self.maybe_prefetch(&snapshot);
        }
        snapshot
    }

    pub(super) fn auto_batch(
        &self,
        state: &MediaState,
        session: u64,
    ) -> Result<Vec<MediaTrack>, String> {
        let mut context = state.clone();
        context.wave_seed = state.track.clone().filter(MediaTrack::can_seed_mix);
        let mut batch = self.fetch_mix_batch(&context);
        if batch.is_err()
            && context.wave_seed.is_some()
            && self.lock().navigation.pending.is_none()
            && self.session.load(Ordering::Relaxed) == session
        {
            context.wave_seed = None;
            batch = self.fetch_mix_batch(&context);
        }
        let mut tracks = batch?;
        let first = tracks
            .iter()
            .position(|track| {
                if self.session.load(Ordering::Relaxed) != session || !self.lock().auto_enabled() {
                    return false;
                }
                self.resolve_playback(track, false)
                    .is_ok_and(|s| !s.stream.preview)
            })
            .ok_or_else(|| MIX_EMPTY.to_owned())?;
        tracks.drain(..first);
        Ok(tracks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(id: &str) -> MediaTrack {
        MediaTrack {
            id: id.into(),
            ..Default::default()
        }
    }

    #[test]
    fn one_search_result_has_a_real_boundary_for_next_and_ended() {
        let mut state = MediaState {
            owner: "ewo.collection".into(),
            auto_mix: true,
            playing: true,
            track: Some(row("one")),
            queue: vec![row("one")],
            ..Default::default()
        };
        assert!(state.ready_for_mix());
        assert!(state.candidates(1, StepReason::User).is_empty());
        assert!(state.candidates(1, StepReason::Finished).is_empty());
        state.repeat = "one".into();
        assert!(!state.ready_for_mix());
        assert_eq!(state.candidates(1, StepReason::Finished), vec![0]);
        state.repeat = "off".into();
        state.playing = false;
        assert!(!state.ready_for_mix());
        state.playing = true;
        state.owner = "other".into();
        assert!(!state.ready_for_mix());
    }

    #[test]
    fn shuffle_can_finish_in_the_middle_of_the_list() {
        let mut state = MediaState {
            owner: "ewo.collection".into(),
            auto_mix: true,
            shuffle: true,
            playing: true,
            track: Some(row("one")),
            queue: vec![row("one"), row("two"), row("three")],
            ..Default::default()
        };
        assert!(!state.ready_for_mix());
        state.navigation.history = vec![2, 1];
        assert!(state.ready_for_mix());
        state.mix_start = Some(3);
        state.queue.push(row("mix"));
        assert_eq!(state.candidates(1, StepReason::Finished), vec![3]);
        state.commit_position(3, false);
        state.station = Some(MIX_STATION.into());
        assert_eq!(state.candidates(-1, StepReason::User), vec![0, 1, 2]);
    }

    #[test]
    fn manual_additions_win_and_survive_disabling_mix() {
        let mut state = MediaState {
            mix_start: Some(1),
            queue: vec![row("played"), row("mix")],
            ..Default::default()
        };
        state.insert_manual(row("first"));
        state.insert_manual(row("second"));
        assert_eq!(state.mix_start, Some(3));
        state.drop_continuation();
        assert_eq!(
            state
                .queue
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>(),
            ["played", "first", "second"]
        );
    }
}
