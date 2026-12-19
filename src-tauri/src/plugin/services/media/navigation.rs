use super::{MediaState, StepReason};
use std::time::{SystemTime, UNIX_EPOCH};

/// Indices identify occurrences, even if a playlist repeats the same source ID.
#[derive(Debug, Default, Clone)]
pub(crate) struct Navigation {
    pub request: u64,
    pub pending: Option<usize>,
    pub history: Vec<usize>,
}

impl Navigation {
    pub fn cancel(&mut self) {
        self.request = self.request.wrapping_add(1);
        self.pending = None;
    }

    pub fn reset(&mut self) {
        self.cancel();
        self.history.clear();
    }
}

impl MediaState {
    pub(super) fn candidates(&self, delta: i32, reason: StepReason) -> Vec<usize> {
        let n = self.queue.len();
        if n == 0 {
            return vec![];
        }
        let current = self.navigation.pending.unwrap_or(self.index).min(n - 1);
        let forward = delta > 0;
        let auto = reason == StepReason::Finished;
        if auto && self.repeat == "one" && self.station.as_deref() != Some(super::MIX_STATION) {
            return vec![self.index];
        }
        let wrap = self.station.is_none()
            && reason != StepReason::Unavailable
            && (!(auto || forward && self.auto_enabled()) || self.repeat == "all");
        if self.shuffle && self.station.is_none() && n > 1 {
            if !forward {
                return self.navigation.history.iter().rev().copied().collect();
            }
            let end = self.mix_start.unwrap_or(n);
            let mut visited = vec![false; end];
            for &index in &self.navigation.history {
                if let Some(slot) = visited.get_mut(index) {
                    *slot = true;
                }
            }
            let mut rows: Vec<_> = (0..end).filter(|i| *i != current && !visited[*i]).collect();
            if rows.is_empty() && wrap {
                rows.extend((0..n).filter(|i| *i != current));
            }
            let mut seed = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as u64;
            for i in (1..rows.len()).rev() {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                rows.swap(i, (seed >> 32) as usize % (i + 1));
            }
            rows.extend(end..n);
            return rows;
        }
        if !forward && self.shuffle && self.mix_start == Some(current) {
            return self.navigation.history.iter().rev().copied().collect();
        }
        let mut rows = Vec::new();
        if forward {
            rows.extend(current + 1..n);
            if wrap {
                rows.extend(0..current);
            }
        } else {
            rows.extend((0..current).rev());
            if wrap {
                rows.extend((current + 1..n).rev());
            }
        }
        if n == 1 && wrap {
            rows.push(0);
        }
        rows
    }

    pub(super) fn commit_position(&mut self, next: usize, backwards: bool) {
        if self.shuffle && self.station.is_none() && self.index != next {
            let history = &mut self.navigation.history;
            if backwards {
                if let Some(pos) = history.iter().rposition(|i| *i == next) {
                    history.truncate(pos);
                }
            } else {
                if history.contains(&next) {
                    history.clear();
                }
                history.push(self.index);
            }
        }
        self.navigation.pending = None;
        self.index = next;
    }
}
