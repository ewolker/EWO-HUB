//! Minimal HTTP client for the Genius lyrics fallback.
//!
//! Genius sits behind a CDN that answers the TLS fingerprint of the generic
//! Rust HTTP client with HTTP 403, even when the request carries a normal
//! browser user agent. WinHTTP is the native Windows stack and is accepted by
//! the CDN, so the last-resort lyrics lookup uses it instead of `reqwest`.
//! The application targets Windows 10/11, so this needs no extra dependency:
//! the WinHTTP bindings already come from `windows-sys`.
//!
//! Only public Genius pages are fetched. The URL is checked here as well as in
//! the lyrics service, so a malformed search response cannot turn the client
//! into a request to another host.

use reqwest::Url;

/// A response body large enough for a Genius page but small enough to keep a
/// hostile response from exhausting memory.
#[cfg(windows)]
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
/// Identify the application instead of pretending to be a browser.
#[cfg(windows)]
const USER_AGENT: &str = "EWO HUB/1.0 (https://github.com/ewolker/EWO-HUB)";
/// Per-phase WinHTTP timeouts; a lyrics fallback must not hang the request.
#[cfg(windows)]
const TIMEOUT_MS: i32 = 10_000;

/// One response from Genius. Non-success statuses are returned to the caller
/// as a normal response: a missing song is not a transport error.
#[derive(Debug)]
pub struct GeniusResponse {
    pub status: u16,
    pub body: String,
}

impl GeniusResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Validates that a URL is an HTTPS Genius URL without credentials.
pub(super) fn checked_url(url: &str) -> Result<Url, String> {
    let parsed = Url::parse(url).map_err(|err| format!("invalid Genius URL: {err}"))?;
    if parsed.scheme() != "https" {
        return Err("Genius URL must use HTTPS".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Genius URL must not carry credentials".to_string());
    }
    match parsed.host_str() {
        Some("genius.com") | Some("www.genius.com") => {}
        _ => return Err("Genius URL points to an unexpected host".to_string()),
    }
    if parsed.port().is_some_and(|port| port != 443) {
        return Err("Genius URL uses an unexpected port".to_string());
    }
    Ok(parsed)
}

/// Fetches a Genius URL through WinHTTP.
///
/// Redirects are disabled on the request handle. The search API already
/// returns canonical song URLs, so a redirect is not needed, and refusing it
/// keeps a compromised response from pointing the request at another host.
#[cfg(windows)]
pub fn get(url: &str) -> Result<GeniusResponse, String> {
    use std::ffi::c_void;
    use std::ptr;

    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
        WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
        WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
        WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
        WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    };

    struct Handle(*mut c_void);

    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_error(label: &str) -> String {
        let code = unsafe { GetLastError() };
        format!("{label} failed (WinHTTP error {code})")
    }

    fn status(request: *mut c_void) -> Result<u16, String> {
        let mut value = 0u32;
        let mut length = std::mem::size_of::<u32>() as u32;
        let mut index = 0u32;
        let ok = unsafe {
            WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                ptr::null(),
                &mut value as *mut u32 as *mut c_void,
                &mut length,
                &mut index,
            )
        };
        if ok == 0 {
            return Err(last_error("WinHttpQueryHeaders"));
        }
        u16::try_from(value).map_err(|_| format!("Genius returned an invalid status {value}"))
    }

    fn body(request: *mut c_void) -> Result<String, String> {
        let mut bytes = Vec::new();
        loop {
            let mut buffer = [0u8; 16 * 1024];
            let mut read = 0u32;
            let ok = unsafe {
                WinHttpReadData(
                    request,
                    buffer.as_mut_ptr() as *mut c_void,
                    buffer.len() as u32,
                    &mut read,
                )
            };
            if ok == 0 {
                return Err(last_error("WinHttpReadData"));
            }
            if read == 0 {
                break;
            }
            if bytes.len() + read as usize > MAX_BODY_BYTES {
                return Err("Genius response is too large".to_string());
            }
            bytes.extend_from_slice(&buffer[..read as usize]);
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    let parsed = checked_url(url)?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "Genius URL has no host".to_string())?;
    let mut target = parsed.path().to_string();
    if target.is_empty() {
        target.push('/');
    }
    if let Some(query) = parsed.query() {
        target.push('?');
        target.push_str(query);
    }

    let agent = wide(USER_AGENT);
    let host = wide(host);
    let target = wide(&target);
    let verb = wide("GET");
    let headers = wide("Accept: */*\r\nAccept-Encoding: identity\r\n");

    let session = Handle(unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        )
    });
    if session.0.is_null() {
        return Err(last_error("WinHttpOpen"));
    }
    let timed = unsafe {
        WinHttpSetTimeouts(
            session.0,
            TIMEOUT_MS,
            TIMEOUT_MS,
            TIMEOUT_MS,
            TIMEOUT_MS * 2,
        )
    };
    if timed == 0 {
        return Err(last_error("WinHttpSetTimeouts"));
    }

    let connect = Handle(unsafe { WinHttpConnect(session.0, host.as_ptr(), 443, 0) });
    if connect.0.is_null() {
        return Err(last_error("WinHttpConnect"));
    }

    let request = Handle(unsafe {
        WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            target.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    });
    if request.0.is_null() {
        return Err(last_error("WinHttpOpenRequest"));
    }

    let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
    let policy_set = unsafe {
        WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        )
    };
    if policy_set == 0 {
        return Err(last_error("WinHttpSetOption"));
    }

    let sent =
        unsafe { WinHttpSendRequest(request.0, headers.as_ptr(), u32::MAX, ptr::null(), 0, 0, 0) };
    if sent == 0 {
        return Err(last_error("WinHttpSendRequest"));
    }
    let received = unsafe { WinHttpReceiveResponse(request.0, ptr::null_mut()) };
    if received == 0 {
        return Err(last_error("WinHttpReceiveResponse"));
    }

    Ok(GeniusResponse {
        status: status(request.0)?,
        body: body(request.0)?,
    })
}

/// Genius is a Windows-only fallback in this application. Keep the crate
/// portable for tests and for a future non-Windows build, but fail explicitly
/// rather than silently returning an empty song.
#[cfg(not(windows))]
pub fn get(_url: &str) -> Result<GeniusResponse, String> {
    Err("the Genius fallback uses WinHTTP and is only available on Windows".to_string())
}

#[cfg(test)]
mod tests {
    use super::checked_url;

    #[test]
    fn accepts_only_https_genius_urls() {
        assert!(checked_url("https://genius.com/Muse-hysteria-lyrics").is_ok());
        assert!(checked_url("https://www.genius.com/Muse-hysteria-lyrics").is_ok());
        assert!(checked_url("https://genius.com:443/Muse-hysteria-lyrics").is_ok());
        assert!(checked_url("https://genius.com/api/search/multi?q=Hysteria%20Muse").is_ok());
    }

    #[test]
    fn rejects_other_hosts_schemes_and_credentials() {
        assert!(checked_url("http://genius.com/Muse-hysteria-lyrics").is_err());
        assert!(checked_url("https://genius.com.evil.test/Muse-hysteria-lyrics").is_err());
        assert!(checked_url("https://genius.com@evil.test/Muse-hysteria-lyrics").is_err());
        assert!(checked_url("https://user@genius.com/Muse-hysteria-lyrics").is_err());
        assert!(checked_url("https://genius.com:444/Muse-hysteria-lyrics").is_err());
        assert!(checked_url("not a url").is_err());
    }
}
