//! Public, ungated Audius streams. The host builds URLs from opaque IDs only.
use super::{collection::CollectionTrack, music::ServiceError, stream_cache::PreparedStream};
use reqwest::blocking::Client;
use serde_json::Value;
use std::{io::Read, sync::OnceLock, time::Duration};

const API: &str = "https://api.audius.co/v1/tracks";
pub const SOURCE: &str = "audius";

fn valid_id(id: &str) -> bool {
    (3..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn get(path: &str, params: &[(&str, &str)]) -> Result<Value, ServiceError> {
    static HTTP: OnceLock<Result<Client, reqwest::Error>> = OnceLock::new();
    let client = HTTP
        .get_or_init(|| {
            Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(8))
                .build()
        })
        .as_ref()
        .map_err(|_| ServiceError::network("Audius client"))?;
    let response = client
        .get(format!("{API}/{path}"))
        .query(&[("app_name", "EWOHUB")])
        .query(params)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|_| ServiceError::network("Audius unavailable"))?;
    let mut body: Value = serde_json::from_reader(response.take(2_000_000))
        .map_err(|_| ServiceError::api("Invalid Audius response"))?;
    Ok(body["data"].take())
}

fn public(t: &Value) -> bool {
    t["is_streamable"] == true
        && t["is_available"] == true
        && t["is_stream_gated"] == false
        && t["is_unlisted"] == false
        && t["is_delete"] == false
        && t["stream_conditions"].is_null()
}

fn track(t: &Value) -> Option<CollectionTrack> {
    let id = t["id"].as_str()?;
    let title = t["title"].as_str()?.trim();
    let artist = t["user"]["name"].as_str()?.trim();
    let seconds = t["duration"].as_i64()?;
    if !public(t)
        || !valid_id(id)
        || title.is_empty()
        || artist.is_empty()
        || title.len() > 512
        || artist.len() > 512
        || !(1..=86400).contains(&seconds)
    {
        return None;
    }
    Some(CollectionTrack {
        recording_sources: Vec::new(),
        saved_recording: None,
        source: SOURCE.into(),
        id: id.into(),
        title: title.into(),
        artists: vec![artist.into()],
        artist_ids: vec![],
        genres: t["genre"].as_str().map(str::to_owned).into_iter().collect(),
        album: None,
        album_id: None,
        duration_ms: Some(seconds * 1000),
        cover_url: None,
        available: true,
        liked: false,
        version: None,
    })
}

pub fn search(query: &str) -> Result<Vec<CollectionTrack>, ServiceError> {
    if query.trim().is_empty() || query.len() > 512 {
        return Ok(vec![]);
    }
    let data = get("search", &[("query", query), ("limit", "20")])?;
    let rows = data
        .as_array()
        .ok_or_else(|| ServiceError::api("Missing Audius results"))?;
    Ok(rows.iter().take(20).filter_map(track).collect())
}

pub fn prepare(id: &str) -> Result<PreparedStream, ServiceError> {
    if !valid_id(id) {
        return Err(ServiceError::new("input", "Invalid Audius ID"));
    }
    let t = get(id, &[])?;
    if t["id"] != id || !public(&t) {
        return Err(ServiceError::new("unavailable", "Audius track unavailable"));
    }
    Ok(PreparedStream {
        url: format!("{API}/{id}/stream?app_name=EWOHUB"),
        preview: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restrict_to_public_streams() {
        let mut t = serde_json::json!({"id":"QxG5o83","title":"Test","duration":141,
            "user":{"name":"Artist"},"is_streamable":true,"is_available":true,
            "is_stream_gated":false,"is_unlisted":false,"is_delete":false});
        assert_eq!(track(&t).and_then(|t| t.duration_ms), Some(141000));
        t["is_stream_gated"] = Value::Bool(true);
        assert!(track(&t).is_none());
        assert!(prepare("../other").is_err());
    }
}
