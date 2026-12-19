use super::{normalized, take_from, Composer, MediaTrack, Profile, Seed};

// Likes, new tracks by familiar artists, related artists, discoveries, experiments.
const SLOTS: [usize; 20] = [0, 1, 2, 0, 3, 1, 2, 0, 1, 2, 0, 3, 2, 1, 0, 4, 1, 2, 0, 3];

pub(super) fn category(track: &MediaTrack, profile: &Profile, seeds: &[Seed]) -> usize {
    if track.liked {
        return 0;
    }
    if track
        .artists
        .iter()
        .any(|artist| profile.weight(artist) > 0.0)
    {
        return 1;
    }
    let affinity = seeds
        .iter()
        .filter(|seed| {
            track
                .artists
                .iter()
                .any(|artist| normalized(artist) == normalized(&seed.artist))
        })
        .map(|seed| seed.affinity)
        .reduce(f64::max)
        .unwrap_or_default();
    if affinity >= 4.0 {
        1
    } else if affinity >= 2.5 {
        2
    } else if affinity >= 1.0 || profile.score(track) > 0.0 {
        3
    } else {
        4
    }
}

pub(super) fn compose(
    mut groups: [Vec<MediaTrack>; 5],
    count: usize,
    offset: usize,
) -> Vec<MediaTrack> {
    let mut composer = Composer::default();
    let mut picked = Vec::new();
    for index in offset..offset + count {
        let primary = SLOTS[index % SLOTS.len()];
        // Relax album and genre constraints before allowing adjacent shared credits.
        let choice = (0..3).find_map(|level| {
            (0..5)
                .map(|delta| (primary + delta) % 5)
                .find_map(|group| take_from(&mut groups[group], &mut composer, level))
        });
        let Some(track) = choice else { break };
        picked.push(track);
    }
    picked
}
