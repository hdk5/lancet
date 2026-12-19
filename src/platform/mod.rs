//! What depends on the operating system: the Windows APIs lancet uses, and the same functions
//! for Linux. Other Unix-like systems use the Linux module, as far as their APIs match.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
mod linux;
#[cfg(unix)]
pub use linux::*;

/// The locale as POSIX systems set it: the first non-empty one of `LC_ALL`,
/// `LC_MESSAGES` and `LANG`, read through `var`.
#[cfg_attr(windows, allow(dead_code))]
fn posix_locale(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(var)
        .find(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_locale_order() {
        let env = |pairs: &'static [(&str, &str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert_eq!(posix_locale(env(&[])), None);
        assert_eq!(
            posix_locale(env(&[("LANG", "ja_JP.UTF-8")])).as_deref(),
            Some("ja_JP.UTF-8")
        );
        let all = &[
            ("LANG", "en_US.UTF-8"),
            ("LC_MESSAGES", "ko_KR"),
            ("LC_ALL", ""),
        ];
        assert_eq!(posix_locale(env(all)).as_deref(), Some("ko_KR"));
        let all = &[("LANG", "en_US"), ("LC_MESSAGES", "ko_KR"), ("LC_ALL", "C")];
        assert_eq!(posix_locale(env(all)).as_deref(), Some("C"));
    }
}
