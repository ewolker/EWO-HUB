use std::collections::BTreeMap;

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Feed, ServiceError};

#[derive(Debug, Default, Serialize, Deserialize)]
pub(in crate::plugin::services) struct Index {
    pub audio: BTreeMap<String, Vec<String>>,
    pub tracks: BTreeMap<String, Track>,
    pub albums: BTreeMap<String, Album>,
    pub insertions: BTreeMap<String, Vec<String>>,
}

impl Index {
    pub fn duration(&self, id: &str) -> Option<i64> {
        self.tracks
            .get(id)?
            .duration_ms
            .filter(|ms| (1..=86_400_000).contains(ms))
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(in crate::plugin::services) struct Track {
    pub title: Option<String>,
    pub artists: Vec<Artist>,
    pub duration_ms: Option<i64>,
    pub version: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(in crate::plugin::services) struct Album {
    pub title: Option<String>,
    pub artists: Vec<Artist>,
    pub release_date: Option<String>,
    pub year: Option<i64>,
    pub volumes: Vec<Vec<String>>,
}

impl Album {
    pub fn year(&self) -> Option<i64> {
        self.year
            .or_else(|| self.release_date.as_deref()?.get(..4)?.parse().ok())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(in crate::plugin::services) struct Artist {
    pub id: Value,
    pub name: String,
}

impl Artist {
    pub fn id(&self) -> Option<String> {
        id(&self.id)
    }
}

pub(in crate::plugin::services) fn id(value: &Value) -> Option<String> {
    let id = match value {
        Value::String(value) => value.clone(),
        Value::Number(value) => value.as_u64()?.to_string(),
        Value::Object(value) => return id(value.get("id")?),
        _ => return None,
    };
    (!id.is_empty() && id.len() <= 16 && id.bytes().all(|c| c.is_ascii_digit())).then_some(id)
}

pub(in crate::plugin::services) fn is_synthetic(id: &str) -> bool {
    // Namespace allocated by the community mods for recordings absent from Yandex.
    id.parse::<u64>()
        .is_ok_and(|value| value >= 500_000_000_000_000)
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Storage {
    url_template: Option<String>,
    track_ids: Vec<Value>,
    tracks: BTreeMap<String, Value>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Source {
    tracks: BTreeMap<String, Value>,
    albums: BTreeMap<String, Value>,
    artists_insertions: BTreeMap<String, Value>,
    tracks_storages: Vec<Storage>,
    supported_versions: Option<Value>,
}

pub(super) fn parse(feed: Feed, bytes: &[u8]) -> Result<Index, ServiceError> {
    let malformed = || ServiceError::api("invalid community recording index");
    let root: Value = serde_json::from_slice(bytes).map_err(|_| malformed())?;
    let mut index = Index::default();
    match feed {
        Feed::FkCensor => {
            let sources: Vec<Source> =
                serde_json::from_value(root.get("sources").cloned().ok_or_else(malformed)?)
                    .map_err(|_| malformed())?;
            for source in &sources {
                // Unknown version-specific schemas must not overwrite known metadata.
                if source.supported_versions.is_some() {
                    continue;
                }
                for (id, value) in &source.tracks {
                    if let Ok(track) = serde_json::from_value::<Track>(value.clone()) {
                        index.tracks.entry(id.clone()).or_insert(track);
                    }
                }
                for (id, value) in &source.albums {
                    if let Some(album) = parse_album(value) {
                        index.albums.entry(id.clone()).or_insert(album);
                    }
                }
                for (id, value) in &source.artists_insertions {
                    let Some(entries) = value.get("tracks").and_then(Value::as_array) else {
                        continue;
                    };
                    index.insertions.entry(id.clone()).or_default().extend(
                        entries
                            .iter()
                            .filter_map(|item| self::id(item.get("releaseId")?)),
                    );
                }
            }
            for source in sources
                .into_iter()
                .rev()
                .filter(|s| s.supported_versions.is_none())
            {
                for storage in source.tracks_storages {
                    for (id, value) in storage.tracks {
                        let raw = value.get("url").unwrap_or(&value);
                        let raw = raw.as_str().map(str::to_owned).or_else(|| self::id(raw));
                        if let Some(raw) = raw {
                            add_link(
                                &mut index,
                                feed,
                                &id,
                                &raw,
                                &value,
                                storage.url_template.as_deref(),
                            );
                        }
                    }
                    for value in storage.track_ids {
                        if let Some(id) = id(&value) {
                            add_link(
                                &mut index,
                                feed,
                                &id,
                                &id,
                                &value,
                                storage.url_template.as_deref(),
                            );
                        }
                    }
                }
            }
        }
        Feed::Liberty => {
            for (id, value) in root
                .get("tracks")
                .and_then(Value::as_object)
                .ok_or_else(malformed)?
            {
                if let Some(url) = value.as_str() {
                    add_link(&mut index, feed, id, url, value, None);
                }
            }
        }
    }
    if index.audio.is_empty() {
        return Err(malformed());
    }
    Ok(index)
}

fn parse_album(value: &Value) -> Option<Album> {
    let mut fields = value.as_object()?.clone();
    let volumes = fields.remove("volumes");
    let mut album: Album = serde_json::from_value(Value::Object(fields)).ok()?;
    if let Some(volumes) = volumes.as_ref().and_then(Value::as_array) {
        album.volumes = volumes
            .iter()
            .map(|volume| {
                volume
                    .as_array()?
                    .iter()
                    .map(id)
                    .collect::<Option<Vec<_>>>()
            })
            .collect::<Option<Vec<_>>>()?;
    }
    Some(album)
}

fn add_link(
    index: &mut Index,
    feed: Feed,
    id: &str,
    raw: &str,
    fields: &Value,
    template: Option<&str>,
) {
    if id.is_empty() || id.len() > 16 || !id.bytes().all(|c| c.is_ascii_digit()) {
        return;
    }
    let raw = template
        .filter(|_| !raw.contains('/') && !raw.contains(':'))
        .map_or_else(|| raw.to_owned(), |template| template.replace("%%", raw));
    let Some(mut url) = audio_url(feed, &raw) else {
        return;
    };
    if let Some(v) = fields.get("v").and_then(|v| {
        v.as_u64()
            .map(|n| n.to_string())
            .or_else(|| v.as_str().map(str::to_owned))
    }) {
        url.query_pairs_mut().append_pair("v", &v);
    }
    let candidates = index.audio.entry(id.to_owned()).or_default();
    let link = url.to_string();
    if candidates.len() < 4 && !candidates.contains(&link) {
        candidates.push(link);
    }
    if let Some(ms) = fields
        .get("durationMs")
        .and_then(Value::as_i64)
        .filter(|ms| (1..=86_400_000).contains(ms))
    {
        index
            .tracks
            .entry(id.to_owned())
            .or_default()
            .duration_ms
            .get_or_insert(ms);
    }
}

fn safe_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.fragment().is_none()
        && !url.path().to_ascii_lowercase().contains("%2f")
}

pub(super) fn audio_url(feed: Feed, raw: &str) -> Option<Url> {
    let url = if raw.contains("://") {
        Url::parse(raw).ok()?
    } else {
        Url::parse(&format!("https://{}", raw.trim_start_matches("//"))).ok()?
    };
    if !safe_https(&url) {
        return None;
    }
    let host = url.host_str()?;
    let path = url.path();
    let allowed = match feed {
        Feed::FkCensor => {
            host == "raw.githubusercontent.com"
                && path
                    .strip_prefix("/fcensor-data/FkCensorData_")
                    .is_some_and(|rest| {
                        rest.split_once('/').is_some_and(|(repo, content)| {
                            repo.len() == 2
                                && repo.bytes().all(|c| c.is_ascii_digit())
                                && (content.starts_with("refs/heads/main/tracks/")
                                    || content.starts_with("main/tracks/"))
                        })
                    })
        }
        Feed::Liberty => {
            (host == "huggingface.co" && path.starts_with("/datasets/naloz/YMliberty/resolve/"))
                || (host == "raw.githubusercontent.com"
                    && path.starts_with("/Hazzz895/FckCensorData/refs/heads/main/tracks/"))
        }
    };
    allowed.then_some(url)
}

pub(super) fn redirect_allowed(url: &Url, previous: &[Url]) -> bool {
    safe_https(url)
        && previous.first().is_some_and(|start| {
            start.host_str() == Some("huggingface.co")
                && url.host_str().is_some_and(|host| {
                    host == "huggingface.co" && url.path().starts_with("/datasets/naloz/YMliberty/")
                        || host.ends_with(".cdn.hf.co")
                        || host == "cdn-lfs.huggingface.co"
                        || host == "cas-bridge.xethub.hf.co"
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fkcensor_preserves_disc_order_duplicates_and_missing_names() {
        let snapshot = parse(Feed::FkCensor, br#"{"sources":[{
            "albums":{"7":{"title":"Release","volumes":[[1,{"id":"2"},"1"],[3]]}},
            "artistsInsertions":{"42":{"tracks":[{"releaseId":3,"index":0}]}},
            "tracksStorages":[{"urlTemplate":"raw.githubusercontent.com/fcensor-data/FkCensorData_01/main/tracks/%%",
              "trackIds":[1,{"id":"2","durationMs":65000,"v":4},"600000001000100"],
              "tracks":{"3":{"url":3}}}]}]}"#).expect("valid index");
        assert_eq!(
            snapshot.albums["7"].volumes,
            [vec!["1", "2", "1"], vec!["3"]]
        );
        assert_eq!(snapshot.duration("2"), Some(65_000));
        assert!(snapshot.audio["2"][0].ends_with("?v=4"));
        assert!(snapshot.audio.contains_key("3"));
        assert_eq!(snapshot.insertions["42"], ["3"]);
        assert!(is_synthetic("600000001000100"));
        assert!(!is_synthetic("110945083"));
    }

    #[test]
    fn liberty_keeps_only_known_audio_origins_and_rejects_empty_updates() {
        let snapshot = parse(Feed::Liberty, br#"{"tracks":{
          "1":"https://huggingface.co/datasets/naloz/YMliberty/resolve/main/1.mp3",
          "2":"https://huggingface.co.evil.test/datasets/naloz/YMliberty/resolve/main/2.mp3",
          "3":"https://raw.githubusercontent.com/Hazzz895/FckCensorData/refs/heads/main/tracks/3.mp3"}}"#).expect("valid index");
        assert_eq!(snapshot.audio.len(), 2);
        assert!(parse(Feed::Liberty, br#"{"tracks":{}}"#).is_err());
        assert!(parse(Feed::Liberty, b"{").is_err());
        assert!(audio_url(
            Feed::Liberty,
            "http://huggingface.co/datasets/naloz/YMliberty/resolve/main/1"
        )
        .is_none());
    }
}
