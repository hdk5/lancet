//! The servers lancet knows.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Server {
    EN,
    JP,
    KR,
}

impl Server {
    /// In the order to prefer when installs of several servers are found.
    pub const ALL: [Server; 3] = [Server::EN, Server::JP, Server::KR];

    /// The game tag the API and the metadata files use; also the default install folder name.
    pub fn tag(self) -> &'static str {
        match self {
            Server::EN => "Arknights_EN",
            Server::JP => "Arknights_JP",
            Server::KR => "Arknights_KR",
        }
    }

    /// The server with this game tag.
    pub fn from_tag(tag: &str) -> Option<Server> {
        Server::ALL.into_iter().find(|s| s.tag() == tag)
    }

    /// The server for a code such as `en` or `JP`.
    pub fn from_code(code: &str) -> Option<Server> {
        Server::ALL
            .into_iter()
            .find(|s| s.name().eq_ignore_ascii_case(code))
    }

    /// The server code: `EN`, `JP` or `KR`.
    pub fn name(self) -> &'static str {
        match self {
            Server::EN => "EN",
            Server::JP => "JP",
            Server::KR => "KR",
        }
    }

    pub fn api(self) -> &'static str {
        match self {
            Server::EN => "https://api-launcher-en.yo-star.com",
            Server::JP => "https://api-launcher-jp.yo-star.com",
            Server::KR => "https://api-launcher-kr.yo-star.com",
        }
    }

    /// The official launcher's update feed.
    pub fn launcher_feed(self) -> &'static str {
        match self {
            Server::EN => {
                "https://launcher-pkg-ark-en.yo-star.com/install_pkg/game_launcher/Arknights_EN/latest.yml"
            }
            Server::JP => {
                "https://launcher-pkg-ark-jp.yo-star.com/install_pkg/game_launcher/Arknights_JP/latest.yml"
            }
            Server::KR => {
                "https://launcher-pkg-ark-kr.yo-star.com/install_pkg/game_launcher/Arknights_KR/latest.yml"
            }
        }
    }

    /// The server for a locale such as `ja-JP` (Windows) or `ja_JP.UTF-8` (POSIX): by its language,
    /// the part before the first `-`, `_`, `.` or `@`. `ja` → JP, `ko` → KR, anything else → EN.
    pub fn for_locale(locale: &str) -> Server {
        let language = locale
            .split(['-', '_', '.', '@'])
            .next()
            .unwrap_or_default();
        if language.eq_ignore_ascii_case("ja") {
            Server::JP
        } else if language.eq_ignore_ascii_case("ko") {
            Server::KR
        } else {
            Server::EN
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_codes() {
        assert_eq!(Server::from_code("jp"), Some(Server::JP));
        assert_eq!(Server::from_code("Kr"), Some(Server::KR));
        assert_eq!(Server::from_code("cn"), None);
        assert_eq!(Server::from_tag("Arknights_KR"), Some(Server::KR));
        assert_eq!(Server::from_tag("Arknights_CN"), None);
        assert_eq!(Server::KR.name(), "KR");
        assert_eq!(Server::KR.tag(), "Arknights_KR");
        assert_eq!(Server::JP.api(), "https://api-launcher-jp.yo-star.com");
    }

    #[test]
    fn server_for_locale() {
        assert_eq!(Server::for_locale("ja-JP"), Server::JP);
        assert_eq!(Server::for_locale("ko"), Server::KR);
        assert_eq!(Server::for_locale("en-GB"), Server::EN);
        assert_eq!(Server::for_locale("jv-ID"), Server::EN);
        assert_eq!(Server::for_locale("ja_JP.UTF-8"), Server::JP);
        assert_eq!(Server::for_locale("KO_KR@euro"), Server::KR);
        assert_eq!(Server::for_locale("ko.UTF-8"), Server::KR);
        assert_eq!(Server::for_locale("C"), Server::EN);
        assert_eq!(Server::for_locale("POSIX"), Server::EN);
        assert_eq!(Server::for_locale("jav_ID"), Server::EN);
    }
}
