/// Language of the operating system interface.
///
/// A fresh installation follows the language of the system. The choice of the
/// user is stored in the configuration and always wins over this value.
#[cfg(windows)]
pub fn system_locale() -> String {
    use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

    // A LANGID keeps the primary language in the low bits.
    let language = unsafe { GetUserDefaultUILanguage() } & 0x3ff;
    match language {
        0x19 => "ru".to_string(), // LANG_RUSSIAN
        _ => "en".to_string(),
    }
}

#[cfg(not(windows))]
pub fn system_locale() -> String {
    "en".to_string()
}
