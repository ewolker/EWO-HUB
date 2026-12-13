//! Manual probe of the HitMoz source.
//!
//! The probe answers one question: does a track of the catalogue really play
//! as a whole recording from this machine? It uses the adapter and the HTTP
//! client of the shell, so the result is the behaviour of the application and
//! not of a script with other tools.
//!
//! Every file is checked the way a player checks it: the status, the type,
//! the size, a seek in the middle, the last byte, and - for the first track
//! of every answer - the whole file, to prove that the recording is not a
//! thirty second cut.
//!
//! Usage: cargo run --example hitmoz_probe

use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use reqwest::redirect::Policy;
use reqwest::StatusCode;

use project_hub_lib::plugin::services::hitmoz::{file_duration_ms, HitMozService, SearchMode};

/// The queries of the acceptance list.
const QUERIES: [&str; 8] = [
    "Ало я в мясо",
    "Полья",
    "собакой сdoхъ",
    "Автостопом по фазе сна",
    "Сонный паралич",
    "Опианариум",
    "Порно",
    "Таблетки",
];

/// How many rows of one answer are checked.
const CHECKED_ROWS: usize = 6;

/// How long the probe waits for the site.
const TIMEOUT: Duration = Duration::from_secs(25);

/// What the delivery network answered about one file.
struct Probe {
    status: u16,
    content_type: String,
    total: Option<u64>,
    accept_ranges: bool,
}

fn main() {
    let service = match HitMozService::new() {
        Ok(service) => service,
        Err(err) => {
            eprintln!("cannot start the probe: {err:?}");
            std::process::exit(1);
        }
    };
    let client = Client::builder()
        .timeout(TIMEOUT)
        .user_agent("EWO-HUB/1.0 (hitmoz probe)")
        // The catalogue is a public site: the probe asks for it directly,
        // the same way the core of the shell does.
        .no_proxy()
        .build()
        .expect("http client");
    // A second client does not follow redirects: it shows whether the site
    // answers with one.
    let strict = Client::builder()
        .timeout(TIMEOUT)
        .user_agent("EWO-HUB/1.0 (hitmoz probe)")
        .no_proxy()
        .redirect(Policy::none())
        .build()
        .expect("http client");

    let mut checked = 0usize;
    let mut broken = 0usize;
    for query in QUERIES {
        for mode in [SearchMode::Title, SearchMode::Artist] {
            let rows = match service.search(query, mode, CHECKED_ROWS) {
                Ok(rows) => rows,
                Err(err) => {
                    println!("== {query} [{}] -> search failed: {err}", mode.as_str());
                    broken += 1;
                    continue;
                }
            };
            println!("== {query} [{}] -> {} rows", mode.as_str(), rows.len());
            for row in &rows {
                println!(
                    "   - {} | {} | {} | {}",
                    row.title,
                    row.artist,
                    row.duration_ms
                        .map(|value| format!("{value} ms"))
                        .unwrap_or_else(|| "no duration".to_string()),
                    row.id
                );
            }
            // The tracks that carry the query in their title or in the name of
            // the artist are the ones the user asked for. The rest of the
            // answer is the ranking of the site.
            let wanted: Vec<&project_hub_lib::plugin::services::hitmoz::HitMozTrack> = rows
                .iter()
                .filter(|row| {
                    let needle = query.to_lowercase();
                    row.title.to_lowercase().contains(&needle)
                        || row.artist.to_lowercase().contains(&needle)
                })
                .collect();
            let targets = if wanted.is_empty() {
                rows.iter().take(1).collect::<Vec<_>>()
            } else {
                wanted
            };
            for (index, row) in targets.iter().enumerate() {
                checked += 1;
                match check_row(
                    &service,
                    &client,
                    &strict,
                    &row.id,
                    row.duration_ms,
                    index == 0,
                ) {
                    Ok(true) => {}
                    Ok(false) => broken += 1,
                    Err(err) => {
                        println!("   ! {}", err);
                        broken += 1;
                    }
                }
            }
        }
    }
    println!("\nchecked tracks: {checked}, problems: {broken}");
    if broken > 0 {
        std::process::exit(2);
    }
}

/// Checks one track of the catalogue.
fn check_row(
    service: &HitMozService,
    client: &Client,
    strict: &Client,
    track_id: &str,
    duration_ms: Option<i64>,
    full: bool,
) -> Result<bool, String> {
    let url = service
        .download_link(track_id)
        .map_err(|err| format!("cannot resolve the file: {err}"))?;
    println!("   file: {url}");
    let probe = ask_file(client, &url).map_err(|err| format!("probe failed: {err}"))?;
    println!(
        "   probe: {} | {} | {} bytes | accept-ranges: {}",
        probe.status,
        probe.content_type,
        probe
            .total
            .map(|value| value.to_string())
            .unwrap_or_else(|| "unknown".to_string()),
        probe.accept_ranges
    );
    if probe.status != StatusCode::PARTIAL_CONTENT.as_u16() {
        return Ok(false);
    }
    if !probe.content_type.starts_with("audio/") {
        return Ok(false);
    }
    let Some(total) = probe.total else {
        return Ok(false);
    };
    let mut ok = true;

    // A seek in the middle of the file proves that the range is answered.
    let seek_from = total / 2;
    let seek_to = seek_from + 999;
    match range(client, &url, seek_from, seek_to) {
        Ok(Some(length)) if length == 1000 => {
            println!("   seek: 206 | {length} bytes at {seek_from}");
        }
        Ok(other) => {
            println!("   seek: failed ({other:?})");
            ok = false;
        }
        Err(err) => {
            println!("   seek: failed ({err})");
            ok = false;
        }
    }

    // The last byte proves that the file is not cut off by the server.
    match range(client, &url, total - 1, total - 1) {
        Ok(Some(1)) => {
            println!("   tail: 206 | 1 byte at {}", total - 1);
        }
        Ok(other) => {
            println!("   tail: failed ({other:?})");
            ok = false;
        }
        Err(err) => {
            println!("   tail: failed ({err})");
            ok = false;
        }
    }

    // The header of the file names the bitrate, so the size of the file gives
    // the length of the recording. A thirty second cut is much shorter than
    // the track it belongs to.
    // A file of the catalogue starts with a tag that can hold a picture, so
    // the first frame of the audio is read from a larger block.
    let head = read_range(client, &url, 0, 65_535)
        .map_err(|err| format!("cannot read the head: {err}"))?;
    if let Some(estimated) = file_duration_ms(&head, total) {
        println!("   mpeg: {estimated} ms from the size of {total} bytes");
        if let Some(expected) = duration_ms {
            let difference = (estimated - expected).abs();
            println!(
                "   duration: catalogue {expected} ms | file {estimated} ms | {difference} ms off"
            );
            // A file of a lower bitrate is shorter, a variable bitrate makes
            // it longer. A cut of the track is far below both bounds.
            if estimated < expected * 70 / 100 || estimated > expected * 130 / 100 {
                ok = false;
            }
        }
    } else {
        println!("   mpeg: no frame header");
        ok = false;
    }

    if full {
        // The whole file is read to prove that the recording plays to its end.
        let response = client
            .get(&url)
            .send()
            .map_err(|err| format!("cannot read the file: {err}"))?;
        let status = response.status().as_u16();
        let body = response
            .bytes()
            .map_err(|err| format!("cannot read the body: {err}"))?;
        println!(
            "   full: {status} | {} bytes | expected {total}",
            body.len()
        );
        if body.len() as u64 != total {
            ok = false;
        }
    }

    if full {
        // The mirrors of the delivery network are counted, so a report can
        // show that a second mirror serves the same recording.
        let files = service
            .files(track_id)
            .map_err(|err| format!("cannot read the mirrors: {err}"))?;
        let mut working = 0usize;
        for file in &files {
            if let Ok(info) = ask_file(client, file) {
                if info.status == StatusCode::PARTIAL_CONTENT.as_u16()
                    && info.content_type.starts_with("audio/")
                {
                    working += 1;
                }
            }
        }
        println!("   mirrors: {working} of {} answer with audio", files.len());
    }

    // The site answers the file directly. A redirect would mean that the link
    // has to be refreshed before it is used.
    let response = strict
        .get(&url)
        .header(RANGE, "bytes=0-1")
        .send()
        .map_err(|err| format!("cannot check the redirect: {err}"))?;
    println!(
        "   redirect check: {} (no redirect expected)",
        response.status().as_u16()
    );

    Ok(ok)
}

/// Asks the delivery network about a file without reading it.
fn ask_file(client: &Client, url: &str) -> Result<Probe, reqwest::Error> {
    let response = client.get(url).header(RANGE, "bytes=0-1").send()?;
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let total = response
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.rsplit('/').next())
        .and_then(|value| value.trim().parse::<u64>().ok());
    let accept_ranges = response
        .headers()
        .get(ACCEPT_RANGES)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.contains("bytes"))
        .unwrap_or(false);
    Ok(Probe {
        status,
        content_type,
        total,
        accept_ranges,
    })
}

/// Reads a range of a file and returns the number of bytes.
fn range(client: &Client, url: &str, from: u64, to: u64) -> Result<Option<u64>, reqwest::Error> {
    let response = client
        .get(url)
        .header(RANGE, format!("bytes={from}-{to}"))
        .send()?;
    if response.status() != StatusCode::PARTIAL_CONTENT {
        return Ok(None);
    }
    let length = response
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    Ok(length)
}

/// Reads the beginning of a file.
fn read_range(client: &Client, url: &str, from: u64, to: u64) -> Result<Vec<u8>, reqwest::Error> {
    let response = client
        .get(url)
        .header(RANGE, format!("bytes={from}-{to}"))
        .send()?;
    Ok(response.bytes()?.to_vec())
}
