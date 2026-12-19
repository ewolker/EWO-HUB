use serde::{Deserialize, Serialize};

/// The requested edition of a recording, independent of provider or client.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackSearchEdition {
    #[default]
    Standard,
    Uncensored,
}

impl TrackSearchEdition {
    /// Only a claim in the catalogue metadata; the lyrics are not verified.
    pub fn accepts(self, title: &str, version: Option<&str>) -> bool {
        if self == Self::Standard {
            return true;
        }
        let title_words = normalized_words(title);
        if without_edition_words(&title_words).next().is_none() {
            return false;
        }
        let text = format!("{title} {}", version.unwrap_or_default()).to_lowercase();
        let words: Vec<_> = text
            .split(|letter: char| !letter.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        let pairs = words.windows(2);
        let clean = is_edited_recording(title, version);
        !clean
            && (words.contains(&"uncensored")
                || pairs
                    .into_iter()
                    .any(|pair| matches!(pair[0], "без" | "до") && pair[1].starts_with("цензур")))
    }

    pub fn matches_query(self, query: &str, title: &str, artists: &[String]) -> bool {
        if self == Self::Standard {
            return true;
        }
        if is_edited_recording(title, None) {
            return false;
        }
        let query = normalized_words(query);
        let candidate = normalized_words(&format!("{} {title}", artists.join(" ")));
        let mut terms = without_edition_words(&query).peekable();
        let unwanted = [
            "cover",
            "кавер",
            "remix",
            "ремикс",
            "karaoke",
            "караоке",
            "instrumental",
            "slowed",
            "sped",
        ];
        let title_words = normalized_words(title);
        terms.peek().is_some()
            && !title_words
                .iter()
                .any(|word| unwanted.contains(&word.as_str()) && !query.contains(word))
            && terms.all(|term| candidate.iter().any(|word| word.as_str() == term))
    }
}

pub fn is_edited_recording(title: &str, version: Option<&str>) -> bool {
    let text = format!("{title} {}", version.unwrap_or_default());
    let words = normalized_words(&text);
    words.iter().any(|word| {
        matches!(
            word.as_str(),
            "clean"
                | "censored"
                | "цензура"
                | "цензурная"
                | "preview"
                | "snippet"
                | "сниппет"
                | "отрывок"
                | "обрезка"
        )
    }) || words.windows(2).any(|pair| {
        matches!(
            (pair[0].as_str(), pair[1].as_str()),
            ("без", "мата")
                | ("с", "цензурой")
                | ("radio", "edit")
                | ("radio", "version")
                | ("радио", "версия")
        )
    })
}

/// Matches recording metadata without treating remixes, covers or edits as the original.
pub fn matches_original_recording(
    title: &str,
    credits: &[String],
    candidate: &str,
    candidate_credits: &[String],
) -> bool {
    if is_edited_recording(candidate, None) {
        return false;
    }
    let title = normalized_words(original_title(title));
    let candidate = normalized_words(candidate);
    let mut expected = without_edition_words(&title).peekable();
    expected.peek().is_some()
        && expected.eq(without_edition_words(&candidate))
        && !credits.is_empty()
        && normalized_credits(credits) == normalized_credits(candidate_credits)
        && !normalized_credits(credits).is_empty()
}

/// Split collaboration markers without splitting a name on an embedded letter.
pub fn split_credits(credit: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut guest = false;
    for part in credit.split([',', '&', ';', '×']) {
        let mut words = Vec::new();
        for word in part.split_whitespace() {
            if matches!(
                word.trim_matches(['.', '(', ')'])
                    .to_ascii_lowercase()
                    .as_str(),
                "feat" | "featuring" | "ft" | "with" | "x"
            ) && !words.is_empty()
            {
                guest |= word.starts_with('(');
                names.push(words.join(" "));
                words.clear();
            } else {
                words.push(word);
            }
        }
        let name = words.join(" ");
        let name = if guest && name.ends_with(')') {
            guest = false;
            name.strip_suffix(')').unwrap_or(&name)
        } else {
            &name
        };
        if !name.is_empty() {
            names.push(name.to_owned());
        }
    }
    names
}

/// Strip only a trailing edition tag on the reference, never a candidate's edit.
pub fn original_title(title: &str) -> &str {
    let title = title.trim();
    for (open, close) in [('(', ')'), ('[', ']')] {
        if let Some((base, label)) = title.strip_suffix(close).and_then(|s| s.rsplit_once(open)) {
            if !base.trim().is_empty()
                && matches!(
                    normalized_words(label).join(" ").as_str(),
                    "clean"
                        | "radio edit"
                        | "radio version"
                        | "без мата"
                        | "с цензурой"
                        | "censored"
                )
            {
                return base.trim_end();
            }
        }
    }
    title
}

fn normalized_credits(credits: &[String]) -> Vec<String> {
    let mut names: Vec<_> = credits
        .iter()
        .flat_map(|credit| split_credits(credit))
        .map(|name| normalized_words(&name).join(" "))
        .filter(|name| !name.is_empty())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

fn normalized_words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace('ё', "е")
        .split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn without_edition_words(words: &[String]) -> impl Iterator<Item = &str> {
    words.iter().enumerate().filter_map(|(index, word)| {
        let word = word.as_str();
        let next = words.get(index + 1).map(String::as_str).unwrap_or_default();
        let previous = index
            .checked_sub(1)
            .and_then(|index| words.get(index))
            .map(String::as_str)
            .unwrap_or_default();
        let qualifier = word == "uncensored"
            || (matches!(word, "до" | "без") && next.starts_with("цензур"))
            || (word.starts_with("цензур") && matches!(previous, "до" | "без"));
        (!qualifier).then_some(word)
    })
}

#[cfg(test)]
mod tests {
    use super::{matches_original_recording, TrackSearchEdition};

    #[test]
    fn collaborations_keep_every_performer() {
        assert_eq!(super::split_credits("Artist (UK)"), ["Artist (UK)"]);
        assert_eq!(super::split_credits("A (feat. B & C)"), ["A", "B", "C"]);
        assert_eq!(
            super::split_credits("полья & собакой сдохъ feat. лезвие сеул"),
            ["полья", "собакой сдохъ", "лезвие сеул"]
        );
        assert!(matches_original_recording(
            "Track",
            &["First ft. Second".into()],
            "Track (uncensored)",
            &["Second & First".into()]
        ));
    }

    #[test]
    fn clean_reference_can_find_an_original_but_not_a_cover() {
        let credits = ["Band".to_string()];
        assert!(matches_original_recording(
            "Song (Radio Edit)",
            &credits,
            "Song (uncensored)",
            &credits
        ));
        assert!(!matches_original_recording(
            "Song",
            &credits,
            "Song (Clean)",
            &credits
        ));
        assert!(!TrackSearchEdition::Uncensored.matches_query("Song", "Song (cover)", &credits));
        assert!(TrackSearchEdition::Uncensored.matches_query(
            "Song remix",
            "Song (Remix)",
            &credits
        ));
    }

    #[test]
    fn original_requires_the_same_title_and_all_artist_credits() {
        let credits = ["Артист".into(), "Гость".into()];
        let external = ["Гость, Артист".into()];
        assert!(matches_original_recording(
            "Трек",
            &credits,
            "Трек (без цензуры)",
            &external
        ));
        assert!(!matches_original_recording(
            "Трек",
            &credits,
            "Трек (Remix) (без цензуры)",
            &external
        ));
        assert!(!matches_original_recording(
            "Трек",
            &credits,
            "Трек (без цензуры)",
            &["Артист".into()]
        ));
    }

    #[test]
    fn uncensored_results_need_an_explicit_version_claim_without_a_clean_marker() {
        let edition = TrackSearchEdition::Uncensored;
        assert!(edition.accepts("Трек (без цензуры)", None));
        assert!(edition.accepts("Track", Some("Uncensored")));
        assert!(!edition.accepts("Track (Explicit)", None));
        assert!(!edition.accepts("Track (Uncensored radio edit)", None));
        assert!(!edition.accepts("Трек (без мата)", None));
        assert!(!edition.accepts("Без цензуры", None));
        assert!(TrackSearchEdition::Standard.accepts("Track (Clean)", None));
    }

    #[test]
    fn an_unrelated_release_with_a_matching_edition_label_is_excluded() {
        let edition = TrackSearchEdition::Uncensored;
        assert!(edition.matches_query(
            "кишлак слёзы без цензуры",
            "Слезы (без цензуры)",
            &["Кишлак".to_owned()]
        ));
        assert!(!edition.matches_query(
            "кишлак без цензуры",
            "Другой трек (без цензуры)",
            &["Другой артист".to_owned()]
        ));
    }
}
